"""Conservative deterministic scalar-to-Blood autoport, with evidence-gated verification and supported cut-over.

The compiler accepts only an explicitly typed, side-effect-free integer subset.
It never imports the source during preview. Verification executes trusted legacy
code through the existing blood-anything commands, not synthesized expected outputs.
"""
from __future__ import annotations

import argparse
import ast
import hashlib
import itertools
import json
import os
from pathlib import Path
import random
import re
import signal
import shutil
import subprocess
import sys
import tempfile

MIN_I64 = -(2**63)
MAX_I64 = 2**63 - 1
MIN_INPUT = -(2**31)
MAX_INPUT = 2**31 - 1
# The existing differential fuzzer mutates one seed argument by +/-1,
# or inserts i32::MAX, zero, -1 or a small positive integer.
PROOF_MIN, PROOF_MAX = MIN_INPUT - 1, MAX_INPUT + 1
PROFILE = "python-int32-v1"
VERSION = 1
MAX_PARAMS = 6
MAX_SOURCE = 1_000_000
MAX_STATIC_ITEMS = 32
MAX_LOWERED_STATEMENTS = 1024


class Refusal(Exception):
    """Unsupported source or failed verification; never silently translate."""


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha_file(path):
    digest=hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda:stream.read(65536),b""):
            digest.update(chunk)
    return digest.hexdigest()


def bounded_command(command, cwd, timeout, env=None):
    """Capture only diagnostic tails and terminate the child's process group on POSIX timeouts."""
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        proc=subprocess.Popen(command,cwd=cwd,env=env,stdout=out,stderr=err,
                              start_new_session=(os.name!="nt"))
        try:
            proc.wait(timeout=timeout)
        except BaseException:
            if os.name!="nt":
                try:
                    os.killpg(proc.pid,signal.SIGKILL)
                except ProcessLookupError:
                    pass
            else:
                proc.kill()
            proc.wait()
            raise
        def tail(stream):
            size=stream.seek(0,os.SEEK_END)
            stream.seek(max(0,size-8192))
            return stream.read().decode("utf-8",errors="replace")
        return subprocess.CompletedProcess(command,proc.returncode,tail(out),tail(err))


def fail(node, why):
    raise Refusal(f"line {getattr(node, 'lineno', '?')}: {why}")


def checked(lo, hi, node):
    if not MIN_I64 <= lo <= hi <= MAX_I64:
        fail(node, "cannot prove this expression fits signed i64 for the input profile")
    return lo, hi


def integer_literal(value, node):
    checked(value, value, node)
    # Avoid a positive literal that cannot be represented before unary negation.
    if value == MIN_I64:
        return "(-9223372036854775807i64 - 1i64)"
    return f"({value}i64)" if value < 0 else f"{value}i64"


class StaticCollection:
    """Compile-time shape with immutable SSA snapshots of scalar elements."""
    def __init__(self, items):
        self.items = tuple(items)


def literal_int(node):
    if isinstance(node, ast.Constant) and type(node.value) is int:
        return node.value
    if isinstance(node, ast.UnaryOp) and isinstance(node.op, (ast.USub, ast.UAdd)):
        n = literal_int(node.operand)
        return -n if isinstance(node.op, ast.USub) else n
    fail(node, "expected a statically known integer literal")


def module_bindings(tree):
    """Conservative binding scan, including nested scopes and wildcard imports."""
    names = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Name) and isinstance(node.ctx, (ast.Store, ast.Del)):
            names.add(node.id)
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            names.add(node.name)
        elif isinstance(node, ast.arg):
            names.add(node.arg)
        elif isinstance(node, ast.alias):
            names.add(node.asname or node.name.split(".")[0])
        elif isinstance(node, (ast.ExceptHandler, ast.MatchAs, ast.MatchStar)) and node.name:
            names.add(node.name)
        elif isinstance(node, ast.MatchMapping) and node.rest:
            names.add(node.rest)
    return names


class Translator:
    """Small typed lowering, no eval and no fixture-dependent code generation."""

    def __init__(self, fn, shadowed=()):
        self.fn = fn
        self.local_counter = 0
        self.nodes = 0
        self.statement_count = 0
        self.result_type = "i64"
        self.shadowed = set(shadowed)
        self.builtin_guards = set()
        self.helpers = {}
        self.in_helper = False

    def builtin(self, name, node):
        if self.in_helper or name in self.shadowed or "*" in self.shadowed:
            fail(node, f"potentially shadowed or unsupported builtin {name}")
        self.builtin_guards.add(name)

    def bind(self, pair, output, indent):
        code, bounds = pair
        local = f"ba_local_{self.local_counter}"
        self.local_counter += 1
        output.append(f"{indent}let {local} = {code}")
        return local, bounds

    def collection(self, node, env):
        if isinstance(node, ast.Name) and isinstance(env.get(node.id), StaticCollection):
            return env[node.id]
        if isinstance(node, (ast.List, ast.Tuple)):
            if len(node.elts) > MAX_STATIC_ITEMS:
                fail(node, "literal collection exceeds static item budget")
            return StaticCollection(self.expr(item, env) for item in node.elts)
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "range":
            self.builtin("range", node)
            if node.keywords or not 1 <= len(node.args) <= 3:
                fail(node, "range requires one to three integer literals")
            values = [literal_int(a) for a in node.args]
            for value in values:
                checked(value, value, node)
            try:
                seq = range(*values)
                if len(seq) > MAX_STATIC_ITEMS:
                    fail(node, "range exceeds static item budget")
            except (ValueError, OverflowError):
                fail(node, "invalid or excessive constant range")
            return StaticCollection((integer_literal(n, node), (n, n)) for n in seq)
        fail(node, "only fixed literal collections and constant range are supported")

    def snapshot(self, collection, output, indent):
        return StaticCollection(self.bind(pair, output, indent) for pair in collection.items)

    def binary(self, node, op_node, a, ab, b, bb):
        if ab is None or bb is None:
            fail(node, "arithmetic requires exact integer operands")
        l, h = ab
        r, s = bb
        if isinstance(op_node, ast.Add):
            op, bounds = "+", (l + r, h + s)
        elif isinstance(op_node, ast.Sub):
            op, bounds = "-", (l - s, h - r)
        elif isinstance(op_node, ast.Mult):
            products = [l * r, l * s, h * r, h * s]
            op, bounds = "*", (min(products), max(products))
        elif isinstance(op_node, ast.FloorDiv) and l >= 0 and r > 0:
            op, bounds = "/", (l // s, h // r)
        else:
            fail(node, "unsupported arithmetic (division needs proven nonnegative numerator and positive divisor)")
        if len(a) + len(b) > 40000:
            fail(node, "arithmetic expression expansion budget exceeded")
        return f"({a} {op} {b})", checked(*bounds, node)

    def define_helper(self, node, env, depth, in_loop):
        args = node.args
        if (depth != 1 or in_loop or node.name in env or node.name in self.helpers
                or node.decorator_list or args.posonlyargs or args.kwonlyargs or args.vararg
                or args.kwarg or args.defaults or args.kw_defaults or getattr(node, "type_params", [])
                or node.returns is not None or any(a.annotation is not None for a in args.args)
                or len(args.args) > MAX_PARAMS or len(node.body) != 1
                or not isinstance(node.body[0], ast.Return) or node.body[0].value is None):
            fail(node, "local helper must be an unannotated direct single-return function without closures")
        # No free names, calls, nested scopes, or collection creation through the helper.
        allowed = {a.arg for a in args.args}
        for part in ast.walk(node.body[0].value):
            if isinstance(part, ast.Name) and part.id not in allowed:
                fail(node, "local helper captures a free name")
            if isinstance(part, (ast.Call, ast.Lambda, ast.NamedExpr, ast.comprehension)):
                fail(node, "nested calls, closures and assignment expressions are unsupported in helpers")
        self.helpers[node.name] = node

    def refine(self, node, env, truth):
        """Narrow simple comparisons against integer constants on a branch."""
        env = env.copy()
        if isinstance(node, ast.UnaryOp) and isinstance(node.op, ast.Not):
            return self.refine(node.operand, env, not truth)
        if isinstance(node, ast.BoolOp):
            if isinstance(node.op, ast.And) and truth or isinstance(node.op, ast.Or) and not truth:
                for value in node.values:
                    env = self.refine(value, env, truth)
            return env
        if not isinstance(node, ast.Compare):
            return env
        if len(node.ops) != 1:
            if truth:
                items = [node.left, *node.comparators]
                for a, operator, b in zip(items, node.ops, items[1:]):
                    env = self.refine(ast.Compare(left=a, ops=[operator], comparators=[b]), env, True)
            return env
        a, b = node.left, node.comparators[0]
        op = type(node.ops[0])
        reverse = {ast.Lt: ast.Gt, ast.LtE: ast.GtE, ast.Gt: ast.Lt, ast.GtE: ast.LtE, ast.Eq:ast.Eq, ast.NotEq:ast.NotEq}
        if not isinstance(a, ast.Name) and isinstance(b, ast.Name) and op in reverse:
            a, b, op = b, a, reverse[op]
        if isinstance(b, ast.Constant) and type(b.value) is int:
            value = b.value
        elif (isinstance(b, ast.UnaryOp) and isinstance(b.op, ast.USub)
              and isinstance(b.operand, ast.Constant) and type(b.operand.value) is int):
            value = -b.operand.value
        else:
            return env
        if (not isinstance(a, ast.Name) or a.id not in env
                or isinstance(env[a.id], StaticCollection) or env[a.id][1] is None):
            return env
        if not truth:
            op = {ast.Lt:ast.GtE, ast.LtE:ast.Gt, ast.Gt:ast.LtE, ast.GtE:ast.Lt,
                  ast.Eq:ast.NotEq, ast.NotEq:ast.Eq}.get(op)
        code, (lo, hi) = env[a.id]
        if op is ast.Lt: hi = min(hi, value - 1)
        elif op is ast.LtE: hi = min(hi, value)
        elif op is ast.Gt: lo = max(lo, value + 1)
        elif op is ast.GtE: lo = max(lo, value)
        elif op is ast.Eq: lo, hi = max(lo, value), min(hi, value)
        # Not-equal exclusions and empty paths are conservatively left broad.
        if lo <= hi:
            env[a.id] = (code, (lo, hi))
        return env

    def return_lines(self, node, env, depth):
        indent = "    " * depth
        if isinstance(node, ast.IfExp):
            cond, bounds = self.expr(node.test, env)
            if bounds is not None:
                fail(node, "conditional return needs an explicit boolean condition")
            yes = self.return_lines(node.body, self.refine(node.test, env, True), depth + 1)
            no = self.return_lines(node.orelse, self.refine(node.test, env, False), depth + 1)
            return [f"{indent}if {cond} {{", *yes, f"{indent}}} else {{", *no, f"{indent}}}"]
        code, bounds = self.expr(node, env)
        if (bounds is None) != (self.result_type == "bool"):
            fail(node, f"return expression does not match {self.result_type} annotation")
        return [f"{indent}return {code}"]

    def expr(self, node, env):
        self.nodes += 1
        if self.nodes > 2000:
            fail(node, "expression budget exceeded")
        if isinstance(node, ast.Constant) and type(node.value) is int:
            return integer_literal(node.value, node), (node.value, node.value)
        if isinstance(node, ast.Constant) and type(node.value) is bool:
            return ("true" if node.value else "false"), None
        if isinstance(node, ast.Name) and node.id in env:
            if isinstance(env[node.id], StaticCollection):
                fail(node, "collection values are only supported by indexing, len or iteration")
            return env[node.id]
        if isinstance(node, ast.Subscript):
            items = self.collection(node.value, env).items
            index = literal_int(node.slice)
            if not -len(items) <= index < len(items):
                fail(node, "constant collection index is out of bounds")
            return items[index]
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name):
            name = node.func.id
            if name == "len":
                self.builtin(name, node)
                if len(node.args) != 1 or node.keywords:
                    fail(node, "len requires one fixed collection")
                n = len(self.collection(node.args[0], env).items)
                return integer_literal(n, node), (n, n)
            if name in self.helpers and name not in env and not self.in_helper:
                helper = self.helpers[name]
                if node.keywords or len(node.args) != len(helper.args.args):
                    fail(node, "local helper requires exact positional arguments")
                values = [self.expr(arg, env) for arg in node.args]
                # Arguments are pure, total scalar expressions proven i64/bool;
                # substitution can duplicate expressions but not effects.
                local_env = {arg.arg: value for arg, value in zip(helper.args.args, values)}
                self.in_helper = True
                try:
                    code, bounds = self.expr(helper.body[0].value, local_env)
                    # Bound expansion size even when helpers repeatedly duplicate expressions.
                    if len(code) > 40000:
                        fail(node, "inlined helper expression budget exceeded")
                    return code, bounds
                finally:
                    self.in_helper = False
            fail(node, "only fixed-collection len and direct local helpers are supported")
        if isinstance(node, ast.UnaryOp):
            if isinstance(node.op, ast.USub) and isinstance(node.operand, ast.Constant) and type(node.operand.value) is int:
                value = -node.operand.value
                return integer_literal(value, node), (value, value)
            code, bounds = self.expr(node.operand, env)
            if isinstance(node.op, ast.Not) and bounds is None:
                return f"(!{code})", None
            if isinstance(node.op, ast.UAdd) and bounds is not None:
                return code, bounds
            if isinstance(node.op, ast.USub) and bounds is not None:
                return f"(-{code})", checked(-bounds[1], -bounds[0], node)
            fail(node, "unsupported unary operator or operand type")
        if isinstance(node, ast.BinOp):
            a, ab = self.expr(node.left, env)
            b, bb = self.expr(node.right, env)
            return self.binary(node, node.op, a, ab, b, bb)
        if isinstance(node, ast.Compare):
            all_nodes = [node.left, *node.comparators]
            values = [self.expr(item, env) for item in all_nodes]
            ops = {ast.Eq: "==", ast.NotEq: "!=", ast.Lt: "<", ast.LtE: "<=", ast.Gt: ">", ast.GtE: ">="}
            parts = []
            for op, (a, ab), (b, bb) in zip(node.ops, values, values[1:]):
                if type(op) not in ops or ab is None or bb is None:
                    fail(node, "only integer comparisons are supported")
                parts.append(f"({a} {ops[type(op)]} {b})")
            return "(" + " && ".join(parts) + ")", None
        if isinstance(node, ast.BoolOp):
            values = [self.expr(v, env) for v in node.values]
            if any(bounds is not None for _, bounds in values):
                fail(node, "Python and/or must have boolean operands, not truthiness")
            op = " && " if isinstance(node.op, ast.And) else " || "
            return "(" + op.join(code for code, _ in values) + ")", None
        fail(node, f"unsupported expression {type(node).__name__}")

    def statements(self, statements, env, depth=1, protected=frozenset(), in_loop=False):
        indent = "    " * depth
        output = []
        terminal = False
        for node in statements:
            self.statement_count += 1
            if self.statement_count > MAX_LOWERED_STATEMENTS:
                fail(node, "lowered statement budget exceeded")
            if terminal:
                fail(node, "unreachable code is not in the supported subset")
            if isinstance(node, ast.Return):
                if in_loop:
                    fail(node, "return inside a statically unrolled loop is unsupported")
                if node.value is None:
                    fail(node, "implicit None return")
                output.extend(self.return_lines(node.value, env, depth))
                terminal = True
            elif isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name):
                name = node.targets[0].id
                if name in protected or name in self.helpers:
                    fail(node, "branch writes to outer bindings and helper rebindings are unsupported")
                if isinstance(node.value, (ast.List, ast.Tuple)) or (
                        isinstance(node.value, ast.Name) and isinstance(env.get(node.value.id), StaticCollection)):
                    env[name] = self.snapshot(self.collection(node.value, env), output, indent)
                else:
                    env[name] = self.bind(self.expr(node.value, env), output, indent)
            elif isinstance(node, ast.AugAssign) and isinstance(node.target, ast.Name):
                name = node.target.id
                if name not in env or name in protected or name in self.helpers or isinstance(env[name], StaticCollection):
                    fail(node, "augmented assignment needs a known scalar local outside protected branches")
                a, ab = env[name]
                b, bb = self.expr(node.value, env)
                env[name] = self.bind(self.binary(node, node.op, a, ab, b, bb), output, indent)
            elif isinstance(node, ast.For) and isinstance(node.target, ast.Name):
                name = node.target.id
                if node.orelse or name in protected or name in self.helpers:
                    fail(node, "loop else or protected loop target is unsupported")
                # Even an empty loop makes its body names local in Python. Reject syntactically
                # unsupported control/effects there as well, rather than silently accepting them.
                if any(isinstance(n, (ast.Return, ast.Break, ast.Continue, ast.Yield, ast.YieldFrom,
                                      ast.Global, ast.Nonlocal, ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))
                       for stmt in node.body for n in ast.walk(stmt)):
                    fail(node, "loop control transfer or nested scope is unsupported")
                iterable = self.snapshot(self.collection(node.iter, env), output, indent)
                for value in iterable.items:
                    env[name] = value
                    body, done = self.statements(node.body, env, depth, protected, True)
                    if done:
                        fail(node, "loop body cannot terminate the function")
                    output.extend(body)
            elif isinstance(node, ast.FunctionDef):
                self.define_helper(node, env, depth, in_loop)
            elif isinstance(node, ast.If):
                condition, bounds = self.expr(node.test, env)
                if bounds is not None:
                    fail(node, "condition must be an explicit boolean comparison")
                yes_env = self.refine(node.test, env, True)
                no_env = self.refine(node.test, env, False)
                outer = protected | frozenset(env)
                yes, yes_returns = self.statements(node.body, yes_env.copy(), depth + 1, outer, in_loop)
                output.extend([f"{indent}if {condition} {{", *yes, f"{indent}}}"])
                no_returns = False
                if node.orelse:
                    no, no_returns = self.statements(node.orelse, no_env.copy(), depth + 1, outer, in_loop)
                    output[-1] += " else {"
                    output.extend([*no, f"{indent}}}"])
                terminal = yes_returns and no_returns
                # After an early return only the opposite branch can reach
                # later statements. Branch-local bindings do not escape.
                if yes_returns and not no_returns:
                    env.clear()
                    env.update(no_env)
                elif no_returns and not yes_returns:
                    env.clear()
                    env.update(yes_env)
            else:
                fail(node, f"unsupported statement {type(node).__name__}")
        return output, terminal

    def lower(self):
        fn = self.fn
        args = fn.args
        if (fn.decorator_list or args.posonlyargs or args.kwonlyargs or args.vararg
                or args.kwarg or args.defaults or args.kw_defaults or getattr(fn, 'type_params', [])):
            fail(fn, "decorators, defaults, generic, variadic or keyword-only signatures require manual migration")
        if not 1 <= len(args.args) <= MAX_PARAMS:
            fail(fn, f"expected 1–{MAX_PARAMS} positional integer parameters")
        if not all(isinstance(a.annotation, ast.Name) and a.annotation.id == "int" for a in args.args):
            fail(fn, "all parameters must be annotated int")
        if not isinstance(fn.returns, ast.Name) or fn.returns.id not in ("int", "bool"):
            fail(fn, "return must be annotated int or bool")
        self.result_type = "bool" if fn.returns.id == "bool" else "i64"
        has_doc = ast.get_docstring(fn, clean=False) is not None
        body = fn.body[1:] if has_doc else fn.body
        if has_doc and body and body[0].lineno <= fn.body[0].end_lineno:
            fail(fn, "docstring and executable statement on the same line are unsupported")
        if not body or body[0].lineno <= fn.lineno or fn.body[0].lineno <= fn.lineno:
            fail(fn, "one-line or empty definitions are unsupported")
        env = {a.arg: (f"ba_arg_{i}", (PROOF_MIN, PROOF_MAX)) for i, a in enumerate(args.args)}
        lines, terminal = self.statements(body, env)
        if not terminal:
            fail(fn, "not all paths return an integer")
        if sum(map(len, lines)) > 250000:
            fail(fn, "generated source budget exceeded")
        signature = ", ".join(f"ba_arg_{i}: i64" for i in range(len(args.args)))
        return f"fn ba_core({signature}) -> {self.result_type} {{\n" + "\n".join(lines) + "\n}\n"


TS_PROFILE = "typescript-int32-v1"
JS_PROFILE = "javascript-int32-v1"
JS_MAX_SAFE = 2**53 - 1
# Restrict lexical syntax rather than accepting arbitrary JavaScript via text substitution.
TS_TOKEN = re.compile(r"\s+|//[^\r\n]*|/\*[\s\S]*?\*/|===|!==|<=|>=|&&|\|\||\+\+|--|[A-Za-z_$][A-Za-z0-9_$]*|[0-9]+|[{}():;,=+*!<>-]")
TS_RESERVED = set("""abstract any as async await bigint boolean break case catch class const
continue debugger declare default delete do else enum export extends false finally for
from function get globalThis if implements import in infer instanceof interface is keyof
let module namespace never new null number object of package private protected public
readonly require return set static string super switch symbol this throw true try type
typeof undefined unique unknown var void while with yield arguments eval""".split())


class TypedScriptParser:
    """A closed, deliberately small ESM TypeScript grammar; never runs source text."""
    def __init__(self, source, typed=True):
        self.typed = typed
        if not source.isascii() or any(ord(c) < 32 and c not in "\t\r\n" for c in source):
            raise Refusal("TypeScript v1 requires ASCII source with ordinary line endings")
        self.tokens = []
        i, line = 0, 1
        while i < len(source):
            match = TS_TOKEN.match(source, i)
            if not match:
                raise Refusal(f"line {line}: unsupported TypeScript token")
            token = match.group()
            if not (token.isspace() or token.startswith(("//", "/*"))):
                self.tokens.append((token, i, line))
                if len(self.tokens) > 16000:
                    raise Refusal("TypeScript token budget exceeded")
            line += token.count("\n") + token.count("\r") - token.count("\r\n")
            i = match.end()
        self.tokens.append(("<eof>", len(source), line))
        self.i = 0
        self.names = set()

    def peek(self):
        return self.tokens[self.i][0]

    def error(self, why):
        raise Refusal(f"line {self.tokens[self.i][2]}: {why}")

    def take(self, expected=None):
        token, offset, line = self.tokens[self.i]
        if token == "<eof>" or (expected is not None and token != expected):
            self.error(f"expected {expected or 'token'}, found {token}")
        self.i += 1
        return token, offset, line

    def accept(self, expected):
        if self.peek() == expected:
            self.take()
            return True
        return False

    def name(self):
        token, _, _ = self.take()
        if not re.fullmatch(r"[a-zA-Z][a-zA-Z0-9_]*", token) or token in TS_RESERVED:
            self.error("expected a non-reserved ASCII identifier")
        return token

    def bind(self, name):
        if name in self.names:
            self.error("duplicate or shadowed declaration")
        self.names.add(name)

    def expression(self, min_precedence=0):
        token, _, line = self.take()
        if token == "(":
            left = self.expression()
            self.take(")")
        elif token in ("!", "-", "+"):
            op = {"!": ast.Not, "-": ast.USub, "+": ast.UAdd}[token]
            left = ast.UnaryOp(op=op(), operand=self.expression(7), lineno=line)
        elif token in ("true", "false"):
            left = ast.Constant(value=token == "true", lineno=line)
        elif token.isascii() and token.isdecimal():
            if len(token) > 16 or (len(token) > 1 and token[0] == "0"):
                self.error("only exact unpadded decimal integer literals are supported")
            left = ast.Constant(value=int(token), lineno=line)
        elif re.fullmatch(r"[a-zA-Z][a-zA-Z0-9_]*", token) and token not in TS_RESERVED:
            left = ast.Name(id=token, ctx=ast.Load(), lineno=line)
        else:
            self.error("unsupported TypeScript expression")
        ops = {"||": (1, ast.Or), "&&": (2, ast.And),
               "===": (3, ast.Eq), "!==": (3, ast.NotEq),
               "<": (4, ast.Lt), ">": (4, ast.Gt), "<=": (4, ast.LtE), ">=": (4, ast.GtE),
               "+": (5, ast.Add), "-": (5, ast.Sub), "*": (6, ast.Mult)}
        while self.peek() in ops and ops[self.peek()][0] >= min_precedence:
            operator, _, line = self.take()
            precedence, kind = ops[operator]
            right = self.expression(precedence + 1)
            if issubclass(kind, ast.cmpop):
                left = ast.Compare(left=left, ops=[kind()], comparators=[right], lineno=line)
            elif issubclass(kind, ast.boolop):
                left = ast.BoolOp(op=kind(), values=[left, right], lineno=line)
            else:
                left = ast.BinOp(left=left, op=kind(), right=right, lineno=line)
        return left

    def block(self):
        _, offset, _ = self.take("{")
        body = []
        while self.peek() != "}":
            token, _, line = self.take()
            if token == "return":
                # JavaScript automatic semicolon insertion makes a newline after return semantic.
                if self.tokens[self.i][2] != line:
                    self.error("return expression must start on the same line")
                value = self.expression()
                self.take(";")
                body.append(ast.Return(value=value, lineno=line))
            elif token == "const":
                name = self.name()
                self.bind(name)
                self.take("=")
                value = self.expression()
                self.take(";")
                body.append(ast.Assign(targets=[ast.Name(id=name, ctx=ast.Store())], value=value, lineno=line))
            elif token == "if":
                self.take("(")
                condition = self.expression()
                self.take(")")
                yes, _ = self.block()
                no = self.block()[0] if self.accept("else") else []
                body.append(ast.If(test=condition, body=yes, orelse=no, lineno=line))
            else:
                self.error(f"unsupported statement {token}")
        self.take("}")
        if not body:
            self.error("empty blocks are unsupported")
        return body, offset + 1

    def functions(self):
        functions = []
        seen = set()
        while self.peek() != "<eof>":
            self.take("export")
            _, _, line = self.take("function")
            symbol = self.name()
            if symbol in seen:
                self.error("duplicate exported function")
            seen.add(symbol)
            self.names = set()
            self.take("(")
            params = []
            if self.peek() != ")":
                while True:
                    name = self.name()
                    self.bind(name)
                    if self.typed:
                        self.take(":")
                        self.take("number")
                    params.append(ast.arg(arg=name, annotation=ast.Name(id="int")))
                    if not self.accept(","):
                        break
            self.take(")")
            result = None
            if self.typed:
                self.take(":")
                result, _, _ = self.take()
                if result not in ("number", "boolean"):
                    self.error("return type must be number or boolean")
            body, insertion = self.block()
            fn = ast.FunctionDef(name=symbol, args=ast.arguments(posonlyargs=[], args=params,
                vararg=None, kwonlyargs=[], kw_defaults=[], kwarg=None, defaults=[]),
                returns=ast.Name(id="int" if result == "number" else "bool") if result else None,
                body=body, decorator_list=[], lineno=line)
            fn.insertion_offset = insertion
            functions.append(fn)
        return functions


class TypedScriptTranslator(Translator):
    """Reuse scalar lowering, but prove exact IEEE-754 integer operations and no -0."""
    def exact(self, node, pair):
        _, bounds = pair
        if bounds is not None and not -JS_MAX_SAFE <= bounds[0] <= bounds[1] <= JS_MAX_SAFE:
            fail(node, "cannot prove exact JavaScript safe-integer arithmetic")
        return pair

    def binary(self, node, op_node, a, ab, b, bb):
        if isinstance(op_node, ast.Mult) and ab is not None and bb is not None:
            if (ab[0] < 0 and bb[0] <= 0 <= bb[1]) or (bb[0] < 0 and ab[0] <= 0 <= ab[1]):
                fail(node, "multiplication may yield JavaScript negative zero")
        return self.exact(node, super().binary(node, op_node, a, ab, b, bb))

    def expr(self, node, env):
        if isinstance(node, ast.UnaryOp) and isinstance(node.op, ast.USub):
            code, bounds = self.expr(node.operand, env)
            if bounds is None or bounds[0] <= 0 <= bounds[1]:
                fail(node, "unary minus may yield JavaScript negative zero")
            return self.exact(node, (f"(-{code})", (-bounds[1], -bounds[0])))
        return self.exact(node, super().expr(node, env))

    def lower(self):
        fn = self.fn
        args = fn.args.args
        if not 1 <= len(args) <= MAX_PARAMS:
            fail(fn, f"expected 1–{MAX_PARAMS} positional number parameters")
        self.result_type = "bool" if fn.returns.id == "bool" else "i64"
        env = {a.arg: (f"ba_arg_{i}", (PROOF_MIN, PROOF_MAX)) for i, a in enumerate(args)}
        lines, terminal = self.statements(fn.body, env)
        if not terminal:
            fail(fn, "not all paths return a supported scalar")
        if sum(map(len, lines)) > 250000:
            fail(fn, "generated source budget exceeded")
        signature = ", ".join(f"ba_arg_{i}: i64" for i in range(len(args)))
        return f"fn ba_core({signature}) -> {self.result_type} {{\n" + "\n".join(lines) + "\n}\n"


NATIVE_EXTENSIONS = {".go":"go", ".c":"c", ".cpp":"cpp", ".cc":"cpp", ".cxx":"cpp", ".rs":"rust", ".cs":"csharp"}
NATIVE_PROFILES = {lang: f"{lang}-int32-v1" for lang in set(NATIVE_EXTENSIONS.values())}
NATIVE_LABELS = {"go":"Go","c":"C","cpp":"C++","rust":"Rust","csharp":"C#"}
NATIVE_TOKEN = re.compile(r"\s+|//[^\r\n]*|/\*[\s\S]*?\*/|==|!=|<=|>=|&&|\|\||->|:=|\+=|-=|\*=|\+\+|--|[A-Za-z_][A-Za-z0-9_]*|[0-9]+(?:i64|LL|ll|L|l)?|[{}():;,=+*!<>/-]")
NATIVE_RESERVED = TS_RESERVED | set("""bool int64 int64_t i64 long _Bool int uint void func fn var
    pub match crate self Self mod use unsafe move mut ref trait impl struct enum union extern
    static signed unsigned double float char short typedef sizeof volatile register auto
    goto defer chan select fallthrough range map interface package namespace class using
    checked unchecked lock base event delegate operator params readonly out in internal
    decimal ulong uint ushort byte sbyte object true false""".split())


class NativeScalarParser(TypedScriptParser):
    """Closed source module grammar. No preprocessing other than approved standard headers."""
    def __init__(self, source, lang):
        self.lang = lang
        self.container = None
        if not source.isascii() or any(ord(c)<32 and c not in "\t\r\n" for c in source):
            raise Refusal("native integer profile requires ASCII source")
        if lang in ("c","cpp"):
            if "\\" in source or "??" in source:
                raise Refusal("C/C++ line splicing and trigraphs are not modeled")
            # Preserve line and character offsets; reject every other directive.
            lines = source.splitlines(keepends=True)
            for i,line in enumerate(lines):
                if line.lstrip().startswith("#"):
                    if not re.fullmatch(r"[ \t]*#[ \t]*include[ \t]*<(?:stdint\.h|stdbool\.h)>[ \t]*(?:\r?\n)?",line):
                        raise Refusal("only stdint.h and stdbool.h includes are modeled")
                    lines[i] = "".join(c if c in "\r\n" else " " for c in line)
            source = "".join(lines)
        self.tokens = []
        i,line=0,1
        while i<len(source):
            match=NATIVE_TOKEN.match(source,i)
            if not match:
                raise Refusal(f"line {line}: unsupported {lang} token")
            token=match.group()
            if not (token.isspace() or token.startswith(("//","/*"))):
                self.tokens.append((token,i,line))
                if len(self.tokens)>16000:
                    raise Refusal("native token budget exceeded")
            line+=token.count("\n")+token.count("\r")-token.count("\r\n")
            i=match.end()
        self.tokens.append(("<eof>",len(source),line))
        self.i=0
        self.names=set()

    def name(self):
        token,_,_=self.take()
        if not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*",token) or token in NATIVE_RESERVED:
            self.error("expected a non-reserved ASCII identifier")
        return token

    def expression(self,min_precedence=0):
        token,_,line=self.take()
        if token=="(":
            left=self.expression()
            self.take(")")
        elif token in ("!","-","+"):
            operand=self.expression(7)
            cls={"!":ast.Not,"-":ast.USub,"+":ast.UAdd}[token]
            left=ast.UnaryOp(op=cls(),operand=operand,lineno=line)
            left.native_bits=None if token=="!" else getattr(operand,"native_bits",64)
        elif token in ("true","false"):
            left=ast.Constant(value=token=="true",lineno=line)
            left.native_bits=None
        elif (m:=re.fullmatch(r"([0-9]+)(i64|LL|ll|L|l)?",token)):
            digits,suffix=m.groups()
            if len(digits)>19 or (len(digits)>1 and digits.startswith("0")):
                self.error("only unpadded decimal integers are supported")
            allowed={"go":(None,),"rust":(None,"i64"),"c":(None,"LL","ll"),"cpp":(None,"LL","ll"),"csharp":(None,"L","l")}
            if suffix not in allowed[self.lang]:
                self.error("integer suffix does not denote a modeled signed 64-bit literal")
            value=int(digits)
            narrow=self.lang!="go" and suffix is None
            if value > (2**31-1 if narrow else MAX_I64):
                self.error("literal exceeds its modeled signed width; use an explicit 64-bit suffix where supported")
            left=ast.Constant(value=value,lineno=line)
            left.native_bits=32 if narrow else 64
        elif re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*",token) and token not in NATIVE_RESERVED:
            left=ast.Name(id=token,ctx=ast.Load(),lineno=line)
            left.native_bits=64
        else:
            self.error("unsupported native expression")
        ops={"||":(1,ast.Or),"&&":(2,ast.And),"==":(3,ast.Eq),"!=":(3,ast.NotEq),
             "<":(4,ast.Lt),">":(4,ast.Gt),"<=":(4,ast.LtE),">=":(4,ast.GtE),
             "+":(5,ast.Add),"-":(5,ast.Sub),"*":(6,ast.Mult),"/":(6,ast.FloorDiv)}
        while self.peek() in ops and ops[self.peek()][0]>=min_precedence:
            operator,_,line=self.take()
            precedence,kind=ops[operator]
            right=self.expression(precedence+1)
            if issubclass(kind,ast.cmpop):
                left=ast.Compare(left=left,ops=[kind()],comparators=[right],lineno=line)
                left.native_bits=None
            elif issubclass(kind,ast.boolop):
                left=ast.BoolOp(op=kind(),values=[left,right],lineno=line)
                left.native_bits=None
            else:
                bits=max(getattr(left,"native_bits",64) or 64,getattr(right,"native_bits",64) or 64)
                left=ast.BinOp(left=left,op=kind(),right=right,lineno=line)
                left.native_bits=bits
        return left

    def end_statement(self):
        if self.accept(";"):
            return
        if self.lang=="go" and (self.peek()=="}" or self.tokens[self.i][2]>self.tokens[self.i-1][2]):
            return
        self.error("expected statement terminator")

    def local_declaration(self,token,line):
        lang=self.lang
        mutable=True
        if lang=="go":
            name=self.name()
            kind,_,_=self.take()
        elif lang=="rust":
            mutable=self.accept("mut")
            name=self.name()
            self.take(":")
            kind,_,_=self.take()
        else:
            mutable=token!="const"
            kind=self.take()[0] if token=="const" else token
            name=self.name()
        if kind not in (self.type_name,"bool","_Bool" if lang=="c" else "bool"):
            self.error("locals must be explicitly signed 64-bit integers or booleans")
        self.take("=")
        value=self.expression()
        self.end_statement()
        self.bind(name)
        self.local_types[name]="i64" if kind==self.type_name else "bool"
        if mutable:
            self.mutable.add(name)
        value.native_expected=self.local_types[name]
        return ast.Assign(targets=[ast.Name(id=name,ctx=ast.Store())],value=value,lineno=line)

    def block(self):
        _,offset,_=self.take("{")
        body=[]
        while self.peek()!="}":
            token,_,line=self.take()
            if token=="return":
                if self.lang=="go" and self.tokens[self.i][2]!=line:
                    self.error("Go return expression must start on the same line")
                value=self.expression()
                self.end_statement()
                body.append(ast.Return(value=value,lineno=line))
            elif token=="if":
                if self.lang in ("c","cpp","csharp"):
                    self.take("(")
                    condition=self.expression()
                    self.take(")")
                else:
                    condition=self.expression()
                yes,_,_=self.block()
                no=self.block()[0] if self.accept("else") else []
                body.append(ast.If(test=condition,body=yes,orelse=no,lineno=line))
                if self.lang=="go":
                    self.accept(";")
            elif ((self.lang=="go" and token=="var")
                  or (self.lang=="rust" and token=="let")
                  or (self.lang in ("c","cpp","csharp") and token in (self.type_name,"bool","_Bool","const"))):
                body.append(self.local_declaration(token,line))
            elif token in self.mutable and self.peek() in ("=","+=","-=","*="):
                operator,_,_=self.take()
                value=self.expression()
                self.end_statement()
                if operator!="=":
                    if self.local_types[token]!="i64":
                        self.error("augmented assignment requires an integer binding")
                    value=ast.BinOp(left=ast.Name(id=token,ctx=ast.Load(),lineno=line),
                                    op={"+=":ast.Add,"-=":ast.Sub,"*=":ast.Mult}[operator](),
                                    right=value,lineno=line)
                    value.native_bits=64
                value.native_expected=self.local_types[token]
                body.append(ast.Assign(targets=[ast.Name(id=token,ctx=ast.Store())],value=value,lineno=line))
            else:
                self.error(f"unsupported native statement {token}")
        _,_,end=self.take("}")
        if not body:
            self.error("empty blocks are unsupported")
        return body,offset+1,end

    def functions(self):
        lang=self.lang
        package_offset,class_offset=None,None
        if lang=="go":
            self.take("package")
            self.container=self.name()
            # Ordinary single-line package statement only for guarded imports.
            _,offset,_=self.tokens[self.i-1]
            package_offset=offset+len(self.container)
            self.end_statement()
        elif lang=="csharp":
            self.take("public")
            self.take("static")
            self.take("class")
            self.container=self.name()
            _,offset,_=self.take("{")
            class_offset=offset+1
        funcs=[]
        seen=set()
        type_name={"go":"int64","c":"int64_t","cpp":"int64_t","rust":"i64","csharp":"long"}[lang]
        self.type_name=type_name
        while self.peek() != ("}" if lang=="csharp" else "<eof>"):
            self.names=set()
            self.local_types={}
            self.mutable=set()
            line=self.tokens[self.i][2]
            if lang=="go":
                self.take("func")
            elif lang=="rust":
                self.take("pub")
                self.take("fn")
            else:
                if lang=="csharp":
                    self.take("public")
                    self.take("static")
                else:
                    self.accept("static")
                result,_,_=self.take()
            symbol=self.name()
            if symbol.lower()=="main" or symbol in seen:
                self.error("duplicate or reserved entry point")
            if lang=="go" and not symbol[0].isupper():
                self.error("Go automatic ports require exported functions")
            seen.add(symbol)
            self.take("(")
            params=[]
            if self.peek()!=")":
                while True:
                    if lang=="go":
                        names=[self.name()]
                        while self.accept(","):
                            names.append(self.name())
                        self.take(type_name)
                    elif lang=="rust":
                        names=[self.name()]
                        self.take(":")
                        self.take(type_name)
                    else:
                        self.take(type_name)
                        names=[self.name()]
                    for name in names:
                        self.bind(name)
                        self.local_types[name]="i64"
                        if lang!="rust":
                            self.mutable.add(name)
                        params.append(ast.arg(arg=name,annotation=ast.Name(id="int")))
                    if not self.accept(","):
                        break
            self.take(")")
            if lang in ("rust","go"):
                if lang=="rust":
                    self.take("->")
                result,_,_=self.take()
            if result not in (type_name,"bool","_Bool" if lang=="c" else "bool"):
                self.error("expected signed 64-bit or boolean return type")
            body,insertion,end=self.block()
            fn=ast.FunctionDef(name=symbol,args=ast.arguments(posonlyargs=[],args=params,vararg=None,
                kwonlyargs=[],kw_defaults=[],kwarg=None,defaults=[]),returns=ast.Name(id="int" if result==type_name else "bool"),
                body=body,decorator_list=[],lineno=line,end_lineno=end)
            fn.insertion_offset=insertion
            fn.native_container=self.container
            fn.native_package_offset=package_offset
            fn.native_class_offset=class_offset
            fn.native_param_type=type_name
            fn.native_return_type=result
            funcs.append(fn)
        if lang=="csharp":
            self.take("}")
        if self.peek()!="<eof>":
            self.error("unexpected source following declarations")
        return funcs


class NativeScalarTranslator(Translator):
    """Integer-only native semantics; refuse overflow even for wrapping languages."""
    def expr(self,node,env):
        code,bounds=super().expr(node,env)
        if bounds is not None and getattr(node,"native_bits",64)==32 and not MIN_INPUT<=bounds[0]<=bounds[1]<=MAX_INPUT:
            fail(node,"cannot prove narrow integer intermediate fits signed i32")
        expected=getattr(node,"native_expected",None)
        if expected is not None and (bounds is None)!=(expected=="bool"):
            fail(node,"unsupported implicit conversion in native scalar assignment")
        return code,bounds

    def lower(self):
        fn=self.fn
        args=fn.args.args
        if not 1<=len(args)<=MAX_PARAMS:
            fail(fn,f"expected 1–{MAX_PARAMS} positional signed 64-bit parameters")
        self.result_type="bool" if fn.returns.id=="bool" else "i64"
        env={a.arg:(f"ba_arg_{i}",(PROOF_MIN,PROOF_MAX)) for i,a in enumerate(args)}
        lines,terminal=self.statements(fn.body,env)
        if not terminal:
            fail(fn,"not all paths return a supported scalar")
        if sum(map(len,lines))>250000:
            fail(fn,"generated source budget exceeded")
        signature=", ".join(f"ba_arg_{i}: i64" for i in range(len(args)))
        return f"fn ba_core({signature}) -> {self.result_type} {{\n"+"\n".join(lines)+"\n}\n"


def source_functions(file,text):
    if file.suffix==".py":
        return ast.parse(text).body
    if file.suffix in NATIVE_EXTENSIONS:
        return NativeScalarParser(text,NATIVE_EXTENSIONS[file.suffix]).functions()
    return TypedScriptParser(text,file.suffix in (".ts",".mts")).functions()


def project_file(root, relative):
    p = Path(relative)
    if p.is_absolute() or not p.parts or any(x == ".." for x in p.parts):
        raise Refusal("source must be a project-relative file")
    file = (root / p).resolve(strict=True)
    if not file.is_file() or not file.is_relative_to(root) or file.suffix not in (".py", ".ts", ".mts", ".js", ".mjs", *NATIVE_EXTENSIONS):
        raise Refusal("source must be a supported source file inside the project")
    if file != root / p:
        raise Refusal("symlinked source paths are unsupported")
    return file


def safe_path(root, relative):
    path = root / relative
    if not path.resolve().is_relative_to(root):
        raise Refusal(f"path escapes project: {relative}")
    for parent in (path, *path.parents):
        if parent == root:
            break
        if parent.is_symlink():
            raise Refusal(f"symlinked migration state is unsupported: {parent}")
    return path


def slug_for(unit_id):
    slug = re.sub(r"[^a-zA-Z0-9]+", "_", unit_id).strip("_").lower() or "unit"
    if slug[0].isdigit():
        slug = "u_" + slug
    if len(slug) > 240:
        raise Refusal("unit slug too long")
    return slug


def port_source(slug, symbol, count, core, return_type, language="Python"):
    # JSON decoding and encoding mirror the existing native C tile-budget showcase.
    error = 'fail PortError { error_type: "ArgumentError", message: "integer arguments required" }'
    lines = [
        f"// Deterministically lowered from {language} source; never derived from test outcomes.",
        f"namespace ba.{slug};", "", "@derive(Eq, Show)", "pub struct PortError {",
        "    pub error_type: str", "    pub message: str", "}", "", core,
        "pub fn dispatch(fn_name: str, args_json: str) -> str fails { PortError } {",
        f'    if fn_name != "{symbol}" {{',
        '        fail PortError { error_type: "UnknownFunction", message: "unknown function: $fn_name" }',
        "    }", "    let args = try {", "        std.json.Value.parse(args_json)?", "    } catch {",
        f"        _ => {error}", "    }", f"    if args.len() != {count}u64 {{", f"        {error}", "    }",
    ]
    for i in range(count):
        lines += [
            f"    let ba_arg_{i} = match args.at_view({i}u64) {{",
            "        .Some(v) => match v.as_i64() {", "            .Some(n) => n,",
            f"            .None => {error},", "        },", f"        .None => {error},", "    }",
            f"    if ba_arg_{i} < {PROOF_MIN}i64 || ba_arg_{i} > {PROOF_MAX}i64 {{", f"        {error}", "    }"
        ]
    invocation = ", ".join(f"ba_arg_{i}" for i in range(count))
    if return_type == "bool":
        lines += [f"    if ba_core({invocation}) {{", '        return "true"', "    }", '    "false"', "}", ""]
    else:
        lines += ["    let out = std.bytes.Bytes.new()", f"    out.push_i64(ba_core({invocation}))",
                  '    out.to_str() ?? ""', "}", ""]
    return "\n".join(lines)


def require_esm_js(root, file):
    """For .js, require the nearest in-project package boundary to be ESM."""
    if file.suffix != ".js":
        return
    for parent in file.parents:
        if not parent.is_relative_to(root):
            break
        package = parent / "package.json"
        if package.exists():
            if package.is_symlink() or package.stat().st_size > MAX_SOURCE:
                raise Refusal("unsupported JavaScript package boundary")
            config = json.loads(package.read_text(encoding="utf-8"))
            require(isinstance(config, dict) and config.get("type") == "module",
                    "automatic .js ports require an explicit ESM package")
            return
    raise Refusal("automatic .js ports require an in-project package.json with type module; use .mjs otherwise")


def script_frontend(root, file, text, symbol):
    typed = file.suffix in (".ts", ".mts")
    require_esm_js(root, file)
    matches = [fn for fn in TypedScriptParser(text, typed).functions() if fn.name == symbol]
    if len(matches) != 1:
        raise Refusal("expected one exported synchronous function")
    fn = matches[0]
    if typed:
        return fn, TypedScriptTranslator(fn), TS_PROFILE, "typescript"
    # No guessing from examples. Require one statically consistent result kind
    # for all control paths under the guarded integer-input contract.
    reasons = []
    for kind in ("int", "bool"):
        fn.returns = ast.Name(id=kind)
        translator = TypedScriptTranslator(fn)
        try:
            translator.lower()
        except Refusal as exc:
            reasons.append(str(exc))
        else:
            return fn, TypedScriptTranslator(fn), JS_PROFILE, "javascript"
    raise Refusal("cannot infer a single integer or boolean result: " + "; ".join(reasons))


def inspect(root, source, symbol):
    file = project_file(root, source)
    data = file.read_bytes()
    if len(data) > MAX_SOURCE:
        raise Refusal("source exceeds static inspection budget")
    text = data.decode("utf-8")
    if file.suffix in NATIVE_EXTENSIONS:
        lang=NATIVE_EXTENSIONS[file.suffix]
        matches=[fn for fn in source_functions(file,text) if fn.name==symbol]
        if len(matches)!=1:
            raise Refusal("expected one eligible native function")
        fn=matches[0]
        return make_plan(root,file,data,fn,NativeScalarTranslator(fn),NATIVE_PROFILES[lang],lang,"native")
    if file.suffix != ".py":
        fn, translator, profile, lang = script_frontend(root, file, text, symbol)
        return make_plan(root, file, data, fn, translator, profile, lang, "wasm")
    tree = ast.parse(text, filename=str(file))
    matches = [n for n in tree.body if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name == symbol]
    if len(matches) != 1 or not isinstance(matches[0], ast.FunctionDef):
        raise Refusal("expected one synchronous top-level function")
    if not re.fullmatch(r"[a-zA-Z][a-zA-Z0-9_]*", symbol):
        raise Refusal("symbol must be a public ASCII identifier")
    fn = matches[0]
    # Reject names rebound or deleted anywhere at module level, including imports,
    # assignments and conditional definitions. Trusted project code is still required.
    for stmt in tree.body:
        if stmt is fn:
            continue
        if any((isinstance(n, ast.Name) and n.id == symbol and isinstance(n.ctx, (ast.Store, ast.Del)))
               or (isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)) and n.name == symbol)
               or (isinstance(n, ast.alias) and (n.asname or n.name.split(".")[0]) in (symbol, "*"))
               for n in ast.walk(stmt)):
            raise Refusal("symbol may be rebound outside its declaration")
    translator = Translator(fn, module_bindings(tree))
    return make_plan(root, file, data, fn, translator, PROFILE, "python", "native")


def make_plan(root, file, data, fn, translator, profile, lang, target):
    symbol = fn.name
    core = translator.lower()
    relative = file.relative_to(root).as_posix()
    unit_id = f"{relative}::{symbol}"
    slug = slug_for(unit_id)
    params = [a.arg for a in fn.args.args]
    port = port_source(slug, symbol, len(params), core, translator.result_type, {"typescript": "TypeScript", "javascript": "JavaScript", "python": "Python", **NATIVE_LABELS}[lang])
    integration=native_integration(root,file,fn,lang,slug) if lang in NATIVE_PROFILES else None
    automatic_apply=integration["automatic_apply_supported"] if integration is not None else True
    return ({"supported": True, "profile": profile, "lang": lang, "target": target, "unit_id": unit_id, "unit_slug": slug,
             "source_file": relative, "source_sha256": sha(data), "symbol": symbol,
             "parameters": params, "builtin_guards": sorted(translator.builtin_guards), "return_type": translator.result_type, "domain": {"min": MIN_INPUT, "max": MAX_INPUT},
             "generated_sha256": sha(port.encode()), "generated_port": port,
             "outside_domain": "legacy fallback after guarded apply" if automatic_apply else "verification only; required integration context is missing",
             "automatic_apply_supported": automatic_apply, "native_integration":integration,
             "proof_scope": "range analysis of supported integer expressions; not formal functional equivalence"},
            fn, data)


def input_rows(symbol, arity):
    # Deterministic boundary matrix plus varied signed and mixed cases.
    values = [0, 1, -1, -10, 10, MIN_INPUT, MAX_INPUT]
    rows = [(0,) * arity]
    for value in values:
        rows.append((value,) * arity)
        for i in range(arity):
            row = [0] * arity
            row[i] = value
            rows.append(tuple(row))
    for a, b in itertools.product([MIN_INPUT, MAX_INPUT, -1, 0, 1], repeat=2):
        rows.append(tuple(a if i % 2 == 0 else b for i in range(arity)))
    rng = random.Random(0)
    rows.extend(tuple(rng.randint(MIN_INPUT, MAX_INPUT) for _ in range(arity)) for _ in range(32))
    return [{"fn": symbol, "args": list(r)} for r in dict.fromkeys(rows)]


def atomic_write(path, data, mode=None):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as temp:
        tmp = Path(temp.name)
        try:
            temp.write(data)
            temp.flush()
            os.fsync(temp.fileno())
            if mode is not None:
                os.chmod(tmp, mode)
        except BaseException:
            tmp.unlink(missing_ok=True)
            raise
    try:
        os.replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


def run_json(binary, root, command, *args, timeout=300):
    proc = subprocess.run([str(binary), command, str(root), *map(str, args)], cwd=root,
                          text=True, capture_output=True, timeout=timeout)
    try:
        result = json.loads(proc.stdout)
    except json.JSONDecodeError:
        result = None
    if proc.returncode != 0:
        detail = json.dumps(result, ensure_ascii=False) if result is not None else proc.stderr
        raise Refusal(f"{command} failed (exit {proc.returncode}): {detail[-5000:]}")
    if not isinstance(result, dict):
        raise Refusal(f"{command} returned no structured result")
    return result


def require(condition, message):
    if not condition:
        raise Refusal(message)


def script_guard_edits(text, fn, plan, wrapper):
    require(wrapper.endswith(".mjs"), "expected Node ESM Wasm wrapper")
    relative = os.path.relpath(wrapper, Path(plan["source_file"]).parent).replace(os.sep, "/")
    require(re.fullmatch(r"[a-zA-Z0-9_./-]+", relative), "unsupported wrapper import path")
    if not relative.startswith("."):
        relative = "./" + relative
    alias = "__ba_auto_" + plan["unit_slug"]
    require(alias not in text, "automation alias collides with source")
    # Avoid coercion, fractional numbers, NaN, infinities and -0. Do not rely on
    # mutable Number.isSafeInteger or Object.is for the runtime domain check.
    cond = " && ".join(
        f'typeof {p} === "number" && {p} >= {MIN_INPUT} && {p} <= {MAX_INPUT} && '
        f'{p} % 1 === 0 && ({p} !== 0 || 1 / {p} > 0)' for p in plan["parameters"])
    args = ", ".join(plan["parameters"])
    result = "number" if plan["return_type"] == "i64" else "boolean"
    newline = "\r\n" if "\r\n" in text else "\n"
    type_argument = f"<{result}>" if plan["lang"] == "typescript" else ""
    guard = newline.join([
        "", "    // blood-anything: verified bounded port; retain original outside domain.",
        f'    if ((globalThis.process?.env?.BLOOD_ANYTHING_MODE ?? "blood").toLowerCase() === "blood" && ({cond})) {{',
        f'        return {alias}{type_argument}("{plan["symbol"]}", {args});', "    }", ""])
    import_line = f'import {{ callBloodSync as {alias} }} from {json.dumps(relative)};{newline}'
    return [(0, import_line), (fn.insertion_offset, guard)]


def go_module(root,file):
    """Only a root module can resolve the generated root/blood cgo packages."""
    for parent in file.parents:
        if not parent.is_relative_to(root):
            break
        candidate=parent/"go.mod"
        if candidate.exists():
            if parent != root or candidate.is_symlink() or candidate.stat().st_size > MAX_SOURCE:
                return None
            match=re.search(r"(?m)^module[ \t]+([A-Za-z0-9][A-Za-z0-9_.\-/]*)[ \t]*\r?$",candidate.read_text(encoding="utf-8"))
            if match and all(p not in ("",".","..") for p in match[1].split("/")):
                return match[1]
            return None
    return None


def native_integration(root,file,fn,lang,slug):
    pkg="ba_"+slug
    folder=f"blood/{slug}"
    artifact=(f"{pkg}.dll" if os.name=="nt" else f"lib{pkg}.dylib" if sys.platform=="darwin" else f"lib{pkg}.so")
    result={"artifact":f"{folder}/{artifact}","link_library":pkg,
            "native_library_directory":folder,"runtime_library_directories":[folder],
            "link_flags":(["-L",folder,"-l"+pkg] if lang in ("c","cpp") else ["-L","native="+folder] if lang=="rust" else []),
            "build_configuration":"Use the host project's verification command with the generated library on its link/load path."}
    if lang=="go":
        module=go_module(root,file)
        source=file.read_bytes().decode("utf-8")
        offset=fn.native_package_offset
        if offset is None or not re.match(r"[ \t]*(?:\r?\n|$)",source[offset:]):
            fn.native_package_offset=None
        # No alternate build tags, multiline package clauses or source imports are supported.
        result["required_environment"]={"CGO_ENABLED":"1"}
        result["go_module"]=module
        result["go_import"]=f"{module}/{folder}" if module else None
        result["build_configuration"]="Root go.mod and CGO_ENABLED=1 required; generated package embeds its link flags."
        result["automatic_apply_supported"]=bool(module and fn.native_package_offset is not None)
    else:
        result["automatic_apply_supported"]=True
    return result


def native_guard_edits(text,fn,plan,wrapper):
    lang=plan["lang"]
    alias="ba_guard_"+plan["unit_slug"]
    prefix="ba_"+plan["unit_slug"]
    require(alias not in text and prefix not in text,"generated native name collides with source")
    params=plan["parameters"]
    args=", ".join(params)
    symbol=plan["symbol"]
    boolean=plan["return_type"]=="bool"
    cond=" && ".join(f"({p} >= {MIN_INPUT} && {p} <= {MAX_INPUT})" for p in params)
    newline="\r\n" if "\r\n" in text else "\n"
    if lang=="go":
        require(wrapper.endswith(".go") and fn.native_package_offset is not None,"expected a Go cgo wrapper and ordinary package clause")
        module=plan["native_integration"].get("go_import")
        require(module,"automatic Go apply requires the root go.mod module")
        common="ba_guard_native_common"
        require(common not in text,"generated Go import alias collides with source")
        imports=f'\nimport {alias}_pkg "{module}"\n'
        shared_imports=f'''\nimport (
    {common}_json "encoding/json"
    {common}_os "os"
    {common}_strings "strings"
)
'''
        guard=f'''
    // blood-anything: bounded verified dispatch; retain original otherwise.
    if {alias}_mode, {alias}_set := {common}_os.LookupEnv("BLOOD_ANYTHING_MODE"); (!{alias}_set || {common}_strings.EqualFold({alias}_mode, "blood")) && ({cond}) {{
        {alias}_raw, {alias}_err := {alias}_pkg.CallBlood("{symbol}", {args})
        if {alias}_err != nil {{ panic({alias}_err) }}
        var {alias}_result {"bool" if boolean else "int64"}
        if {alias}_err = {common}_json.Unmarshal({alias}_raw, &{alias}_result); {alias}_err != nil {{ panic({alias}_err) }}
        return {alias}_result
    }}
'''
        return [(fn.native_package_offset,imports.replace("\n",newline)),(fn.native_package_offset,shared_imports.replace("\n",newline)),(fn.insertion_offset,guard.replace("\n",newline))]
    if lang in ("c","cpp"):
        require(wrapper.endswith("_host.h"),"expected native C ABI header")
        relative=os.path.relpath(wrapper,Path(plan["source_file"]).parent).replace(os.sep,"/")
        require(re.fullmatch(r"[A-Za-z0-9_./-]+",relative),"unsupported native wrapper include path")
        includes=f'''#include "{relative}"
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <inttypes.h>
#include <errno.h>
'''
        fmt='"[' + ','.join('%" PRId64 "' for _ in params) + ']"'
        result_code=(
            f'''        if ({alias}_len == 4 && memcmp({alias}_out, "true", 4) == 0) {{ errno = {alias}_saved_errno; return true; }}
        if ({alias}_len == 5 && memcmp({alias}_out, "false", 5) == 0) {{ errno = {alias}_saved_errno; return false; }}
        abort();''' if boolean else
            f'''        {alias}_out[{alias}_len] = '\\0';
        char *{alias}_end = NULL;
        errno = 0;
        intmax_t {alias}_result = strtoimax((const char *){alias}_out, &{alias}_end, 10);
        if (errno == ERANGE || {alias}_end == (char *){alias}_out || {alias}_end != (char *){alias}_out + {alias}_len || {alias}_result < INT64_MIN || {alias}_result > INT64_MAX) abort();
        errno = {alias}_saved_errno;
        return (int64_t){alias}_result;''')
        guard=f'''
    /* blood-anything: bounded verified dispatch; retain original otherwise. */
    const int {alias}_saved_errno = errno;
    const char *{alias}_mode = getenv("BLOOD_ANYTHING_MODE");
    if ((!{alias}_mode || strcmp({alias}_mode, "blood") == 0) && ({cond})) {{
        char {alias}_args[128];
        uint8_t {alias}_out[64];
        uint32_t {alias}_len = 0;
        int {alias}_size = snprintf({alias}_args, sizeof {alias}_args, {fmt}, {args});
        if ({alias}_size < 0 || (size_t){alias}_size >= sizeof {alias}_args || blood_thread_enter() != 0) abort();
        int32_t {alias}_rc = {prefix}_call((const uint8_t *)"{symbol}", sizeof "{symbol}" - 1,
            (const uint8_t *){alias}_args, (size_t){alias}_size, {alias}_out, sizeof {alias}_out - 1, &{alias}_len);
        int32_t {alias}_trap = blood_last_trap_code();
        blood_thread_leave();
        if ({alias}_rc != 0 || {alias}_trap != 0 || {alias}_len >= sizeof {alias}_out) abort();
{result_code}
    }}
    errno = {alias}_saved_errno;
'''
        return [(0,includes.replace("\n",newline)),(fn.insertion_offset,guard.replace("\n",newline))]
    if lang=="rust":
        require(wrapper.endswith("_host.h"),"expected native ABI contract")
        declarations=f'''#[link(name = "{prefix}")]
unsafe extern "C" {{
    #[link_name = "blood_thread_enter"] fn {alias}_enter() -> i32;
    #[link_name = "blood_thread_leave"] fn {alias}_leave();
    #[link_name = "blood_last_trap_code"] fn {alias}_trap() -> i32;
    #[link_name = "{prefix}_call"] fn {alias}_call(n: *const u8, nl: usize, a: *const u8, al: usize, o: *mut u8, cap: usize, len: *mut u32) -> i32;
}}
'''
        fmt="["+",".join(["{}"]*len(params))+"]"
        guard=f'''
    // blood-anything: bounded verified dispatch; retain original otherwise.
    if std::env::var("BLOOD_ANYTHING_MODE").map_or(true, |m| m.eq_ignore_ascii_case("blood")) && ({cond}) {{
        let ba_name = b"{symbol}";
        let ba_args = format!("{fmt}", {args});
        let mut ba_out = [0u8; 64];
        let mut ba_len = 0u32;
        let (ba_rc, ba_trap) = unsafe {{
            assert_eq!({alias}_enter(), 0, "Blood thread registration failed");
            let rc = {alias}_call(ba_name.as_ptr(), ba_name.len(), ba_args.as_ptr(), ba_args.len(), ba_out.as_mut_ptr(), ba_out.len(), &mut ba_len);
            let trap = {alias}_trap();
            {alias}_leave();
            (rc, trap)
        }};
        assert!(ba_rc == 0 && ba_trap == 0 && (ba_len as usize) <= ba_out.len(), "Blood ABI call failed");
        return std::str::from_utf8(&ba_out[..ba_len as usize]).expect("invalid Blood UTF-8").parse::<{"bool" if boolean else "i64"}>().expect("invalid Blood scalar result");
    }}
'''
        # The source grammar disallows arbitrary local declarations; still
        # reject parameter collisions with generated local names.
        require(not set(params)&{"ba_name","ba_args","ba_out","ba_len","ba_rc","ba_trap"},"native guard local name collision")
        return [(0,declarations.replace("\n",newline)),(fn.insertion_offset,guard.replace("\n",newline))]
    if lang=="csharp":
        require(wrapper.endswith("_host.h") and fn.native_class_offset is not None,"expected native ABI contract and static class")
        attribute=f'global::System.Runtime.InteropServices.DllImport("{prefix}", CallingConvention=global::System.Runtime.InteropServices.CallingConvention.Cdecl, ExactSpelling=true'
        declarations=f'''
    [{attribute}, EntryPoint="blood_thread_enter")]
    private static extern int {alias}_enter();
    [{attribute}, EntryPoint="blood_thread_leave")]
    private static extern void {alias}_leave();
    [{attribute}, EntryPoint="blood_last_trap_code")]
    private static extern int {alias}_trap();
    [{attribute}, EntryPoint="{prefix}_call")]
    private static extern int {alias}_call(byte[] n, global::System.UIntPtr nl, byte[] a, global::System.UIntPtr al,
        [global::System.Runtime.InteropServices.Out] byte[] o, global::System.UIntPtr cap, out uint len);
'''
        # Use a unique generated prefix for every local to avoid parameter collisions.
        mode=alias+"_mode"
        guard=f'''
        // blood-anything: bounded verified dispatch; retain original otherwise.
        var {mode} = global::System.Environment.GetEnvironmentVariable("BLOOD_ANYTHING_MODE");
        if (({mode} == null || global::System.String.Equals({mode}, "blood", global::System.StringComparison.OrdinalIgnoreCase)) && ({cond})) {{
            var {alias}_n = global::System.Text.Encoding.UTF8.GetBytes("{symbol}");
            var {alias}_a = global::System.Text.Json.JsonSerializer.SerializeToUtf8Bytes(new long[] {{ {args} }});
            var {alias}_o = new byte[64];
            if ({alias}_enter() != 0) throw new global::System.InvalidOperationException("Blood thread registration failed");
            uint {alias}_len;
            int {alias}_rc, {alias}_t;
            try {{
                {alias}_rc = {alias}_call({alias}_n, (global::System.UIntPtr){alias}_n.Length, {alias}_a, (global::System.UIntPtr){alias}_a.Length,
                    {alias}_o, (global::System.UIntPtr){alias}_o.Length, out {alias}_len);
                {alias}_t = {alias}_trap();
            }} finally {{ {alias}_leave(); }}
            if ({alias}_rc != 0 || {alias}_t != 0 || {alias}_len > {alias}_o.Length) throw new global::System.InvalidOperationException("Blood ABI call failed");
            return global::System.Text.Json.JsonSerializer.Deserialize<{"bool" if boolean else "long"}>(new global::System.ReadOnlySpan<byte>({alias}_o, 0, (int){alias}_len));
        }}
'''
        return [(fn.native_class_offset,declarations.replace("\n",newline)),(fn.insertion_offset,guard.replace("\n",newline))]
    raise Refusal("unsupported native guarded integration")


def guard_edits(text, fn, plan, wrapper):
    if plan.get("lang") in NATIVE_PROFILES:
        return native_guard_edits(text,fn,plan,wrapper)
    if plan.get("lang") in ("typescript", "javascript"):
        return script_guard_edits(text, fn, plan, wrapper)
    lines = text.splitlines(keepends=True)
    body = fn.body[1:] if ast.get_docstring(fn, clean=False) is not None else fn.body
    line = body[0].lineno - 1
    # Inserting before the first executable statement keeps the original body and docstring.
    indent = re.match(r"[ \t]*", lines[line]).group()
    require(indent and set(indent) == {" "}, "guarded cut-over requires space indentation")
    require(body[0].col_offset == len(indent), "unsupported inline body")
    wrapper_module = wrapper.removesuffix(".py").replace("/", ".")
    require(wrapper.endswith(".py") and all(re.fullmatch(r"[a-zA-Z_][a-zA-Z0-9_]*", p)
                                            for p in wrapper_module.split(".")), "wrapper is not importable")
    alias = "__ba_auto_" + plan["unit_slug"]
    require(alias not in text, "automation alias collides with source")
    # Avoid redefining a global built-in name; reject non-exact ints and subclasses.
    # The environment switch permits explicit rollback to the old runtime path without edits.
    cond = " and ".join(f"{alias}_bi.type({p}) is {alias}_bi.int and {MIN_INPUT} <= {p} <= {MAX_INPUT}"
                        for p in plan["parameters"])
    for name in plan.get("builtin_guards", []):
        require(name in ("len", "range"), "unknown builtin guard")
        cond += f' and {alias}_bi.globals().get("{name}", {alias}_bi.{name}) is {alias}_bi.{name}'
    args = ", ".join(plan["parameters"])
    newline = "\r\n" if lines[line].endswith("\r\n") else "\n"
    guard = [
        f"{indent}# blood-anything: verified automatic port; retain original outside domain.",
        f"{indent}import builtins as {alias}_bi",
        f"{indent}import os as {alias}_os",
        f'{indent}if {alias}_os.environ.get("BLOOD_ANYTHING_MODE", "blood").lower() == "blood" and ({cond}):',
        f"{indent}    from {wrapper_module} import call_blood as {alias}_call",
        f'{indent}    return {alias}_call("{plan["symbol"]}", {args})',
    ]
    return [(sum(map(len, lines[:line])), newline.join(guard) + newline)]


def compose_guards(original, entries):
    text = original.decode("utf-8")
    slugs = [plan["unit_slug"] for plan, _, _ in entries]
    require(len(slugs) == len(set(slugs)), "autoport slug collision")
    edits = []
    for plan, fn, wrapper in entries:
        require(plan["source_sha256"] == sha(original), "unit source fingerprint differs")
        edits.extend(guard_edits(text, fn, plan, wrapper))
    # Every offset refers to the same original document. Inserting in reverse
    # order prevents earlier inserts (including ESM imports) from shifting it.
    for offset, insertion in sorted(dict.fromkeys(edits), key=lambda e: e[0], reverse=True):
        text = text[:offset] + insertion + text[offset:]
    if entries[0][0]["lang"] == "python":
        ast.parse(text)
    return text.encode()


def guarded_source(data, fn, plan, wrapper):
    return compose_guards(data, [(plan, fn, wrapper)])


def apply_guard(root, plan, fn, original, wrapper, verify_cmd, timeout):
    return apply_guard_group(root, [(plan, fn, wrapper)], original, verify_cmd, timeout)


def apply_guard_group(root, entries, original, verify_cmd, timeout):
    require(bool(entries), "no verified functions to apply")
    plan = entries[0][0]
    source = project_file(root, plan["source_file"])
    slugs = [p["unit_slug"] for p, _, _ in entries]
    require(all(p["source_file"] == plan["source_file"] for p, _, _ in entries), "file transaction cannot span files")
    backup = safe_path(root, f'.blood-anything/units/{slugs[0]}/lift-backup.json')
    for slug in slugs:
        require(not safe_path(root, f".blood-anything/units/{slug}/lift-backup.json").exists(), "existing rollback backup must be resolved first")
    require(source.read_bytes() == original, "source changed since preview")
    next_bytes = compose_guards(original, entries)
    # Real staged units have registered configuration. Bind the verification
    # command to exactly those artifacts, not guessed link names or stale state.
    evidence={}
    units=[]
    native_manifests=[]
    def remember(path):
        require(path.is_file() and path.stat().st_size<=134217728,"missing or oversized staged evidence")
        evidence[path]=sha_file(path)
    for p,_,wrapper in entries:
        cfg_path=safe_path(root,f'.blood-anything/units/{p["unit_slug"]}/unit.json')
        unit={"unit_slug":p["unit_slug"],"symbol":p["symbol"],"lang":p["lang"],"profile":p["profile"],
              "wrapper_file":wrapper,"domain":p["domain"],"native_integration":p.get("native_integration")}
        if cfg_path.is_file():
            cfg=json.loads(cfg_path.read_text(encoding="utf-8"))
            require(isinstance(cfg.get("wrapper_file"),str) and Path(cfg["wrapper_file"]).as_posix()==wrapper and isinstance(cfg.get("bridge_artifact"),str),
                    "staged bridge configuration changed before cut-over")
            unit["artifact"]=Path(cfg["bridge_artifact"]).as_posix()
            for path in (cfg_path,safe_path(root,wrapper),safe_path(root,cfg["bridge_artifact"]),
                         safe_path(root,f'blood/{p["unit_slug"]}/port.blood'),
                         safe_path(root,f'.blood-anything/units/{p["unit_slug"]}/cases.jsonl'),
                         safe_path(root,f'.blood-anything/units/{p["unit_slug"]}/effects.jsonl'),
                         safe_path(root,".blood-anything/manifest.lock")):
                remember(path)
            if p["lang"] in NATIVE_PROFILES:
                require(unit["artifact"]==p["native_integration"]["artifact"],"native integration artifact differs from registered bridge")
                oracle_path=safe_path(root,f'.blood-anything/units/{p["unit_slug"]}/autoport-oracle.json')
                manifest=validate_native_oracle(root,p,oracle_path)
                remember(oracle_path)
                native_manifests.append((p,oracle_path,manifest))
        if p.get("lang")=="go":
            remember(safe_path(root,"go.mod"))
        units.append(unit)
    mode = source.stat().st_mode & 0o777
    payload = {"source_file": plan["source_file"], "original": original.decode("utf-8"),
               "before_sha256": sha(original), "after_sha256": sha(next_bytes),
               "unit_slugs": slugs, "rollback_anchor": slugs[0]}
    contract={"schema_version":1,"source_file":plan["source_file"],"rollback_anchor":slugs[0],
              "source_sha256_before":payload["before_sha256"],"source_sha256_after":payload["after_sha256"],
              "units":units,"mode":"blood"}
    backup.parent.mkdir(parents=True, exist_ok=True)
    with backup.open("xb") as f:
        f.write(json.dumps(payload, ensure_ascii=False).encode())
        f.flush()
        os.fsync(f.fileno())
    contract_path=None
    try:
        require(project_file(root,plan["source_file"]).read_bytes() == original, "source changed before cut-over; backup retained")
        with tempfile.NamedTemporaryFile(prefix="cutover-",suffix=".json",dir=backup.parent,delete=False) as f:
            contract_path=Path(f.name)
            f.write(json.dumps(contract,ensure_ascii=False).encode())
            f.flush()
            os.fsync(f.fileno())
        atomic_write(source, next_bytes, mode)
        proc=bounded_command(verify_cmd,root,timeout,{**os.environ,"BLOOD_ANYTHING_MODE":"blood",
                              "BLOOD_ANYTHING_CUTOVER_CONTRACT":str(contract_path)})
        require(proc.returncode == 0, f"post-cut-over verification failed: {(proc.stderr or proc.stdout)[-2000:]}")
        require(project_file(root,plan["source_file"]).read_bytes() == next_bytes, "verification command edited source")
        for path,digest in evidence.items():
            checked_path=safe_path(root,path.relative_to(root))
            require(checked_path.is_file() and checked_path.stat().st_size<=134217728 and sha_file(checked_path)==digest,
                    "verification command modified staged evidence")
        for p,path,expected in native_manifests:
            require(validate_native_oracle(root,p,path)==expected,"verification command changed native oracle evidence")
    except BaseException:
        try:
            current=project_file(root,plan["source_file"]).read_bytes()
        except (Refusal,OSError):
            raise Refusal(f"source path changed during verification; preserved recovery backup {backup}")
        if current==next_bytes:
            atomic_write(source,original,mode)
            backup.unlink()
        elif current==original:
            backup.unlink()
        else:
            raise Refusal(f"source changed during verification; preserved edits and recovery backup {backup}")
        raise
    finally:
        if contract_path is not None:
            contract_path.unlink(missing_ok=True)
    return {"status":"applied","rollback_backup":str(backup.relative_to(root)),
            "rollback_anchor":slugs[0],"unit_slugs":slugs,
            "source_sha256_after":sha(next_bytes),"guarded":True,"verification_contract":contract}


def native_compiler(command, cwd, timeout, env=None):
    """Compile the real isolated source snapshot using a trusted local toolchain."""
    executable=shutil.which(command[0])
    require(executable,f"missing native toolchain: {command[0]}")
    proc=bounded_command([executable,*command[1:]],cwd,timeout,env)
    require(proc.returncode==0,f"native oracle compilation failed: {(proc.stderr or proc.stdout)[-4000:]}")


def native_command_path(root,path):
    # A relative executable must include a slash so subprocesses do not search PATH.
    return "./"+path.relative_to(root).as_posix()


def compile_go_oracle(folder, fn, plan, original, timeout):
    (folder/"go.mod").write_text("module bloodanything.local/oracle\n\ngo 1.18\n",encoding="utf-8")
    main=fn.native_container=="main"
    source_dir=folder if main else folder/"legacy"
    source_dir.mkdir(exist_ok=True)
    (source_dir/"source.go").write_bytes(original)
    callee=plan["symbol"] if main else "legacy."+plan["symbol"]
    import_legacy="" if main else '    legacy "bloodanything.local/oracle/legacy"\n'
    arguments=", ".join(f"args[{i}]" for i in range(len(plan["parameters"])))
    driver=f'''package main
import (
    "bufio"
    "encoding/json"
    "fmt"
    "os"
{import_legacy})
func main() {{
    input := bufio.NewScanner(os.Stdin)
    enc := json.NewEncoder(os.Stdout)
    for input.Scan() {{
        var args []int64
        if err := json.Unmarshal(input.Bytes(), &args); err != nil || len(args) != {len(plan["parameters"])} {{
            fmt.Fprintln(os.Stderr,"invalid oracle arguments")
            os.Exit(2)
        }}
        result := {callee}({arguments})
        if err := enc.Encode(map[string]any{{"status":"return","v":result}}); err != nil {{
            os.Exit(3)
        }}
    }}
    if input.Err()!=nil {{os.Exit(4)}}
}}
'''
    (folder/"driver.go").write_text(driver,encoding="utf-8")
    binary=folder/("oracle.exe" if os.name=="nt" else "oracle")
    env={**os.environ,"GOPROXY":"off","GOSUMDB":"off","GOTOOLCHAIN":"local","GOWORK":"off",
         "GOFLAGS":"-mod=readonly","GOENV":"off","GO111MODULE":"on","CGO_ENABLED":"0"}
    for key in ("GOOS","GOARCH","GOCACHEPROG","GOEXPERIMENT"):
        env.pop(key,None)
    version=subprocess.run(["go","version"],capture_output=True,text=True,timeout=10)
    require(version.returncode==0 and re.match(r"go version go[0-9]",version.stdout),"Go programming language toolchain is missing or invalid")
    native_compiler(["go","build","-trimpath","-o",str(binary),"."],folder,timeout,env)
    require(binary.is_file(),"Go compiler did not produce the oracle executable")
    return [binary.name]


def compile_c_oracle(folder, fn, plan, original, timeout):
    cpp=plan["lang"]=="cpp"
    suffix=".cpp" if cpp else ".c"
    (folder/("legacy"+suffix)).write_bytes(original)
    params=", ".join(f"int64_t a{i}" for i in range(len(plan["parameters"])))
    args=", ".join(f"a{i}" for i in range(len(plan["parameters"])))
    linkage='extern "C" ' if cpp else ""
    wrapper=f'''#include <stdint.h>
#include "legacy{suffix}"
#if defined(_WIN32)
#define BA_EXPORT __declspec(dllexport)
#else
#define BA_EXPORT __attribute__((visibility("default")))
#endif
{linkage}BA_EXPORT int64_t ba_oracle_call({params}) {{
    return (int64_t){plan["symbol"]}({args});
}}
'''
    require(plan["symbol"]!="ba_oracle_call","symbol conflicts with the generated oracle entry point")
    (folder/("driver"+suffix)).write_text(wrapper,encoding="utf-8")
    lib="oracle.dll" if os.name=="nt" else "oracle.dylib" if sys.platform=="darwin" else "oracle.so"
    flags=["-shared"] if os.name=="nt" else ["-dynamiclib","-fPIC"] if sys.platform=="darwin" else ["-shared","-fPIC"]
    native_compiler(["g++" if cpp else "gcc","-std=c++17" if cpp else "-std=c11",
                     "-O2",*flags,"driver"+suffix,"-o",lib],folder,timeout)
    require((folder/lib).is_file(),"C/C++ compiler did not produce the oracle library")
    driver=f'''import ctypes
import json
from pathlib import Path
import sys
library = ctypes.CDLL(str(Path(__file__).resolve().with_name({lib!r})))
call = library.ba_oracle_call
call.argtypes = [ctypes.c_int64] * {len(plan["parameters"])}
call.restype = ctypes.c_int64
for line in sys.stdin:
    args = json.loads(line)
    if not isinstance(args, list) or len(args) != {len(plan["parameters"])} or not all(type(v) is int and -(2**63) <= v < 2**63 for v in args):
        raise ValueError("invalid oracle arguments")
    result = call(*args)
    print(json.dumps({{"status":"return","v": {"bool(result)" if plan["return_type"]=="bool" else "result"}}}), flush=True)
'''
    (folder/"driver.py").write_text(driver,encoding="utf-8")
    return ["@python","driver.py"]


def compile_rust_oracle(folder, fn, plan, original, timeout):
    (folder/"legacy.rs").write_bytes(original)
    args=", ".join(f"args[{i}]" for i in range(len(plan["parameters"])))
    driver=f'''#[path = "legacy.rs"]
mod legacy;
use std::io::{{self,BufRead,Write}};
fn main() -> Result<(),Box<dyn std::error::Error>> {{
    let input=io::stdin();
    let mut out=io::stdout().lock();
    for line in input.lock().lines() {{
        let line=line?;
        let body=line.trim().strip_prefix('[').and_then(|s|s.strip_suffix(']')).ok_or("invalid oracle arguments")?;
        let args=body.split(',').map(|s|s.trim().parse::<i64>()).collect::<Result<Vec<_>,_>>()?;
        if args.len() != {len(plan["parameters"])} {{ return Err("invalid oracle arity".into()); }}
        let result=legacy::{plan["symbol"]}({args});
        writeln!(out, r#"{{{{"status":"return","v":{{}}}}}}"#, result)?;
        out.flush()?;
    }}
    Ok(())
}}
'''
    (folder/"driver.rs").write_text(driver,encoding="utf-8")
    binary="oracle.exe" if os.name=="nt" else "oracle"
    native_compiler(["rustc","--edition=2021","-O","-o",binary,"driver.rs"],folder,timeout)
    require((folder/binary).is_file(),"Rust compiler did not produce oracle")
    return [binary]


def compile_csharp_oracle(folder, fn, plan, original, timeout):
    require(fn.native_container!="BAOracleDriver","class conflicts with generated oracle")
    (folder/"Legacy.cs").write_bytes(original)
    args=", ".join(f"args[{i}]" for i in range(len(plan["parameters"])))
    driver=f'''using System;
using System.Text.Json;
internal static class BAOracleDriver {{
    public static void Main() {{
        string? line;
        while ((line=Console.ReadLine()) != null) {{
            var args=JsonSerializer.Deserialize<long[]>(line);
            if (args == null || args.Length != {len(plan["parameters"])}) throw new ArgumentException("invalid oracle arguments");
            var result={fn.native_container}.{plan["symbol"]}({args});
            Console.WriteLine(JsonSerializer.Serialize(new {{status="return",v=result}}));
        }}
    }}
}}
'''
    (folder/"Driver.cs").write_text(driver,encoding="utf-8")
    (folder/"oracle.csproj").write_text('''<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net8.0</TargetFramework>
    <Nullable>enable</Nullable>
    <UseAppHost>false</UseAppHost>
    <AssemblyName>oracle</AssemblyName>
  </PropertyGroup>
</Project>
''',encoding="utf-8")
    (folder/"NuGet.Config").write_text('<?xml version="1.0"?><configuration><packageSources><clear /></packageSources></configuration>\n',encoding="utf-8")
    env={**os.environ,"DOTNET_CLI_TELEMETRY_OPTOUT":"1","DOTNET_NOLOGO":"1","DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE":"true",
         "MSBUILDDISABLENODEREUSE":"1","DOTNET_CLI_USE_MSBUILD_SERVER":"0"}
    isolated=["-p:ImportDirectoryBuildProps=false","-p:ImportDirectoryBuildTargets=false",
              "-p:ImportDirectoryPackagesProps=false","-p:UseSharedCompilation=false"]
    native_compiler(["dotnet","restore","oracle.csproj","--configfile","NuGet.Config","-p:NuGetAudit=false",*isolated],folder,timeout,env)
    native_compiler(["dotnet","build","oracle.csproj","--no-restore","-c","Release","-o","out",*isolated],folder,timeout,env)
    shutil.rmtree(folder/"obj",ignore_errors=True)
    require((folder/"out/oracle.dll").is_file(),"C# compiler did not produce oracle")
    return ["@dotnet","out/oracle.dll"]


def native_oracle_files(folder):
    """Bound complete, regular-file-only oracle inventory; no project symlinks."""
    require(folder.is_dir() and not folder.is_symlink(),"missing or linked native oracle directory")
    files={}
    directories=[folder]
    entries=total=0
    while directories:
        for path in directories.pop().iterdir():
            entries+=1
            require(entries<=500,"native oracle entry inventory exceeds budget")
            require(not path.is_symlink(),"unexpected native oracle symlink")
            if path.is_dir():
                directories.append(path)
                continue
            require(path.is_file(),"unexpected native oracle artifact type")
            size=path.stat().st_size
            total+=size
            require(size<=134217728 and total<=536870912,"native oracle artifact exceeds size budget")
            files[path.relative_to(folder).as_posix()]=sha_file(path)
            require(len(files)<=200,"native oracle file inventory exceeds budget")
    require(files,"empty native oracle inventory")
    return dict(sorted(files.items()))


def validate_native_oracle(root, plan, manifest_path):
    require(manifest_path.is_file() and manifest_path.stat().st_size<=1048576,"missing or oversized automatic native oracle manifest")
    manifest=json.loads(manifest_path.read_text(encoding="utf-8"))
    require(manifest.get("schema_version")==1 and manifest.get("source_sha256")==plan["source_sha256"]
            and manifest.get("unit_id")==plan["unit_id"],"native oracle manifest identity mismatch")
    state=safe_path(root,f'.blood-anything/units/{plan["unit_slug"]}/oracle')
    files=manifest.get("files")
    expected={(state/relative).relative_to(root).as_posix():digest for relative,digest in native_oracle_files(state).items()}
    require(files==expected,"native oracle artifact changed or inventory mismatch")
    require(plan["source_sha256"] in files.values(),"native source snapshot is not in oracle inventory")
    cmd=manifest.get("oracle_cmd")
    require(isinstance(cmd,list) and cmd and all(isinstance(s,str) and s for s in cmd),"invalid native oracle command")
    # The generated executable or protocol driver must also be inventoried.
    require(any(s.startswith("./") and s[2:] in files for s in cmd),"native oracle command is not bound to an artifact")
    return manifest


def prepare_native_oracle(root,plan,fn,original,state,timeout,resume):
    manifest_path=safe_path(root,state.relative_to(root)/"autoport-oracle.json")
    old_manifest=None
    if resume:
        validate_native_oracle(root,plan,manifest_path)
        old_manifest=manifest_path.read_bytes()
    final=safe_path(root,state.relative_to(root)/"oracle")
    if not resume:
        require(not final.exists() and not manifest_path.exists(),"native oracle already exists")
    temp=Path(tempfile.mkdtemp(prefix="oracle-build-",dir=state))
    previous=None
    installed=False
    committed=False
    try:
        compiler={"go":compile_go_oracle,"c":compile_c_oracle,"cpp":compile_c_oracle,
                  "rust":compile_rust_oracle,"csharp":compile_csharp_oracle}[plan["lang"]]
        # Build outside the project hierarchy: ancestor Go workspaces, .NET
        # global.json/Directory.Build.* and local build files cannot affect the
        # isolated original-source oracle. Copy the bounded exact inventory into
        # a sibling staging directory before atomically replacing project state.
        with tempfile.TemporaryDirectory(prefix="ba-native-oracle-") as build:
            build_path=Path(build).resolve()
            require(not build_path.is_relative_to(root),"native compiler temporary directory must be outside the project")
            relative_cmd=compiler(build_path,fn,plan,original,timeout)
            inventory=native_oracle_files(build_path)
            for relative in inventory:
                dest=temp/relative
                dest.parent.mkdir(parents=True,exist_ok=True)
                shutil.copy2(build_path/relative,dest)
            require(native_oracle_files(temp)==inventory,"native oracle changed during copy")
        files={(final/relative).relative_to(root).as_posix():digest for relative,digest in inventory.items()}
        if relative_cmd[0]=="@python":
            cmd=[sys.executable,"-I",native_command_path(root,final/relative_cmd[1])]
        elif relative_cmd[0]=="@dotnet":
            cmd=[str(Path(shutil.which("dotnet")).resolve()),native_command_path(root,final/relative_cmd[1])]
        else:
            cmd=[native_command_path(root,final/relative_cmd[0]),*relative_cmd[1:]]
        require(any(s.startswith("./") and s[2:] in files for s in cmd),"native oracle driver is not inventoried")
        manifest={"schema_version":1,"unit_id":plan["unit_id"],"source_sha256":plan["source_sha256"],
                  "oracle_cmd":cmd,"files":files}
        if resume:
            previous=Path(tempfile.mkdtemp(prefix="oracle-old-",dir=state))
            previous.rmdir()
            os.replace(final,previous)
        os.replace(temp,final)
        installed=True
        atomic_write(manifest_path,(json.dumps(manifest,indent=2)+"\n").encode())
        validated=validate_native_oracle(root,plan,manifest_path)
        committed=True
        return validated
    finally:
        if temp.exists():
            shutil.rmtree(temp)
        if not committed:
            if installed and final.exists():
                shutil.rmtree(final)
            if previous is not None and previous.exists():
                os.replace(previous,final)
            if old_manifest is not None:
                if not manifest_path.is_file() or manifest_path.read_bytes()!=old_manifest:
                    atomic_write(manifest_path,old_manifest)
            else:
                manifest_path.unlink(missing_ok=True)
        elif previous is not None and previous.exists():
            shutil.rmtree(previous)


def native_contract(plan,fn,oracle):
    return {"unit_id":plan["unit_id"],"slug":plan["unit_slug"],"lang":plan["lang"],
            "source_file":plan["source_file"],"symbol":plan["symbol"],"target":"native",
            "functions":[{"name":plan["symbol"],"start_line":fn.lineno,"end_line":fn.end_lineno,
                "params":[{"name":p,"source_type":fn.native_param_type,"blood_type":"i64"} for p in plan["parameters"]],
                "return_source_type":fn.native_return_type,"return_blood_type":plan["return_type"],
                "is_async":False,"is_method":False,"class_name":None,"detected_effects":[],"can_throw":False}],
            "detected_effects":[],"legacy_loc":fn.end_lineno-fn.lineno+1,"bridge_artifact":None,
            "wrapper_file":None,"is_stateful":False,"oracle_cmd":oracle["oracle_cmd"]}


def execute(binary, root, plan, fn, original, *, apply=False, verify_cmd=(), iterations=100, timeout=300, resume=False):
    require(1 <= iterations <= 100_000, "fuzz iterations must be 1–100000")
    require(not apply or plan.get("automatic_apply_supported",True), "native cut-over integration requirements are not met; use --verify or provide a root Go module")
    require(not apply or verify_cmd, "apply requires a post-edit verification command after --")
    require(not apply or iterations >= 100, "apply requires at least 100 fuzz iterations")
    slug = plan["unit_slug"]
    state = safe_path(root, f".blood-anything/units/{slug}")
    pkg = safe_path(root, f"blood/{slug}")
    marker = safe_path(root, state.relative_to(root) / "autoport.json")
    port_file = safe_path(root, pkg.relative_to(root) / "port.blood")
    for directory in (state, pkg):
        if directory.exists() and any(p.is_symlink() for p in directory.rglob("*")):
            raise Refusal("symlinked unit files are unsupported")
    for relative in (".blood-anything/manifest.lock", ".blood-anything/analysis.json", "blood/workspace.blood"):
        safe_path(root, relative)
    identity = {k: plan[k] for k in ("profile", "unit_id", "source_sha256", "generated_sha256")}
    identity["schema_version"] = VERSION
    if resume:
        require(marker.is_file() and json.loads(marker.read_text()) == identity,
                "resume requires matching automation marker, unchanged source and generated port")
        require(port_file.is_file() and sha(port_file.read_bytes()) == plan["generated_sha256"],
                "resume will not overwrite a missing or modified generated port")
    else:
        require(not state.exists() and not pkg.exists(), "unit already has migration state; use --resume only for an unchanged autoport")
        manifest = root / ".blood-anything/manifest.lock"
        if manifest.is_file():
            require(slug not in json.loads(manifest.read_text()).get("units", {}),
                    "unit already exists in manifest; review migration state manually")
        state.mkdir(parents=True)
        atomic_write(marker, (json.dumps(identity, indent=2) + "\n").encode())
    require(not (state / "lift-backup.json").exists(), "unit has an active rollback backup")

    def check_source():
        require(project_file(root, plan["source_file"]).read_bytes() == original,
                "legacy source changed during automation")

    oracle=None
    native=plan["lang"] in NATIVE_PROFILES
    if native:
        check_source()
        try:
            oracle=prepare_native_oracle(root,plan,fn,original,state,timeout,resume)
        except (Refusal,OSError,ValueError,subprocess.SubprocessError):
            # Failed initial compilation must not strand an otherwise empty unit.
            if not resume and list(state.iterdir())==[marker]:
                marker.unlink()
                state.rmdir()
            raise
        check_source()
    def invoke(command, *args):
        check_source()
        if oracle is not None:
            require(validate_native_oracle(root,plan,state/"autoport-oracle.json")==oracle,"native oracle manifest changed")
        result = run_json(binary, root, command, *args, timeout=timeout)
        check_source()
        if oracle is not None:
            require(validate_native_oracle(root,plan,state/"autoport-oracle.json")==oracle,"native oracle changed during execution")
        return result

    if native:
        if resume:
            cfg=json.loads(safe_path(root,state.relative_to(root)/"unit.json").read_text(encoding="utf-8"))
        else:
            contract=state/"autoport-contract.json"
            atomic_write(contract,(json.dumps(native_contract(plan,fn,oracle),indent=2)+"\n").encode())
            cfg=invoke("register-adapter",contract)
        require(cfg.get("oracle_cmd")==oracle["oracle_cmd"],"registered oracle command differs from generated contract")
    else:
        invoke("analyze", "--json")
        cfg = invoke("register", plan["unit_id"])
    require(cfg.get("unit_slug", cfg.get("slug")) == slug and cfg.get("unit_id") == plan["unit_id"]
            and cfg.get("source_file") == plan["source_file"] and cfg.get("lang") == plan["lang"]
            and cfg.get("target") == plan["target"] and not cfg.get("is_stateful")
            and not cfg.get("detected_effects") and len(cfg.get("functions", [])) == 1,
            "registered unit does not match the pure static plan")
    signature = cfg["functions"][0]
    parameter_type = {"typescript": "f64", "javascript": "std.json.Value"}.get(plan["lang"],"i64")
    result_type = ("std.json.Value" if plan["lang"] == "javascript" else
                   "f64" if plan["lang"] == "typescript" and plan["return_type"] == "i64" else plan["return_type"])
    require(signature["name"] == plan["symbol"] and [p["name"] for p in signature["params"]] == plan["parameters"]
            and all(p["blood_type"] == parameter_type for p in signature["params"])
            and signature["return_blood_type"] == result_type,
            "recording signature differs from translated signature")
    rows = input_rows(plan["symbol"], len(plan["parameters"]))
    inputs = state / "autoport-inputs.jsonl"
    atomic_write(inputs, ("\n".join(json.dumps(row) for row in rows) + "\n").encode())
    recorded = invoke("record", slug, "--inputs", inputs, "--json")
    require(recorded.get("cases_recorded") == len(rows) and recorded.get("effects_recorded") == 0,
            "recording incomplete or observable effects detected")
    bridge = invoke("bridge", slug, "--json")
    actual_port = Path(bridge["port_file"])
    if not actual_port.is_absolute():
        actual_port = root / actual_port
    require(actual_port.resolve() == port_file.resolve(), "unexpected generated port path")
    if not resume:
        atomic_write(port_file, plan["generated_port"].encode())
    require(sha(port_file.read_bytes()) == plan["generated_sha256"], "port changed before gate")
    gate = invoke("gate", slug, "--release", "--json")
    require(gate.get("passed") is True and gate.get("cases_matched") == len(rows)
            and gate.get("cases_total") == len(rows), "gate did not pass all recorded cases")
    fuzz = invoke("fuzz", slug, "--iterations", iterations, "--shrink", "--json")
    require(fuzz.get("iterations") == iterations and fuzz.get("divergences_found") == 0
            and bool(fuzz.get("receipt_evidence_sha256")), "fuzzing did not complete with current evidence and zero divergences")
    audit = invoke("audit", slug, "--json")
    require(audit.get("integrity_ok") is True and audit.get("receipt_current") is True,
            "gate receipt is no longer current")
    receipt = json.loads((root / ".blood-anything/manifest.lock").read_text())["units"][slug]["gate_receipt"]
    require(receipt["evidence_sha256"] == fuzz["receipt_evidence_sha256"],
            "fuzz results do not bind to the current gate receipt")
    wrapper = bridge["wrapper_file"]
    if Path(wrapper).is_absolute():
        wrapper = Path(wrapper).relative_to(root).as_posix()
    else:
        wrapper = Path(wrapper).as_posix()
    require(safe_path(root, wrapper).is_file(), "missing generated wrapper")
    result = {"status": "verified", "unit_slug": slug, "profile": plan["profile"], "domain": plan["domain"],
              "gate": gate, "fuzz": fuzz, "audit": audit, "source_modified": False, "wrapper_file": wrapper,
              "automatic_apply_supported":plan.get("automatic_apply_supported",True)}
    if oracle is not None:
        result["oracle_manifest"] = (state/"autoport-oracle.json").relative_to(root).as_posix()
        result["native_integration"]=plan["native_integration"]
    if apply:
        require(sha(port_file.read_bytes()) == plan["generated_sha256"], "port changed before cut-over")
        result.update(apply_guard(root, plan, fn, original, wrapper, verify_cmd, timeout))
        result["source_modified"] = True
        result["receipt_note"] = "source changed by guarded cut-over; receipt describes pre-cut-over evidence"
    return result



# Deliberately bounded read-only project scan. Project staging is sequential:
# the existing lockfile is shared across units, and failures remain visible.
SKIP_DIRS = {".git", ".blood-anything", "blood", "target", "build", "dist",
             "__pycache__", ".venv", "venv", "node_modules", ".pytest_cache", "tests", "test"}


AUTO_EXTENSIONS = {".py":"python", ".ts":"typescript", ".mts":"typescript", ".js":"javascript", ".mjs":"javascript", **NATIVE_EXTENSIONS}
MANUAL_EXTENSIONS = {".tsx":"typescript", ".cts":"typescript", ".jsx":"javascript", ".cjs":"javascript",
                     ".h":"c", ".hpp":"cpp"}


def autoport_capabilities():
    """Machine-readable contract, not an assertion that any candidate is eligible."""
    shared = {
        "parameters": {"min": 1, "max": MAX_PARAMS, "domain": {"min": MIN_INPUT, "max": MAX_INPUT}},
        "result_kinds": ["integer", "boolean"], "proof_halo": {"min": PROOF_MIN, "max": PROOF_MAX},
        "source_bytes_max": MAX_SOURCE, "proof_kind": "static numeric range and modeled semantics",
        "automatic_equivalence_proven": False, "outside_domain": "legacy fallback after guarded apply",
    }
    script_features = ["exact integer literals", "safe-integer + - *", "strict integer comparisons",
                       "explicit boolean logic", "const locals", "braced if/else", "return"]
    return {
        "profiles": [
            {"id":PROFILE,"language":"python","extensions":[".py"],"target":"native","runtime":"Python 3.10+",
             "signature":"explicit int parameters; int or bool result",
             "features":["integer + - *","proven nonnegative floor division","integer comparisons","boolean logic",
                         "branches and conditional returns","local scalar rebinding","fixed lists/tuples and indexing",
                         "bounded for loops","pure local helper inlining"],
             "limits":{"static_items":MAX_STATIC_ITEMS,"lowered_statements":MAX_LOWERED_STATEMENTS},
             **shared},
            {"id":TS_PROFILE,"language":"typescript","extensions":[".ts",".mts"],"target":"wasm","runtime":"Node ESM 22+",
             "signature":"typed number parameters; number or boolean result","features":script_features,
             "numeric_constraints":{"safe_integer_min":-JS_MAX_SAFE,"safe_integer_max":JS_MAX_SAFE,"negative_zero":"excluded"},
             **shared},
            {"id":JS_PROFILE,"language":"javascript","extensions":[".js",".mjs"],"target":"wasm","runtime":"Node ESM 22+",
             "signature":"untyped positional parameters; statically consistent result",
             "features":script_features,"numeric_constraints":{"safe_integer_min":-JS_MAX_SAFE,"safe_integer_max":JS_MAX_SAFE,
                 "negative_zero":"excluded"},"js_module_boundary":"explicit in-project package.json type module for .js",**shared},
            *[{"id":NATIVE_PROFILES[lang],"language":lang,"extensions":[ext for ext,l in NATIVE_EXTENSIONS.items() if l==lang],
             "target":"native","runtime":runtime,"signature":signature,
             "features":["integer + - *","division with proven nonnegative numerator and positive divisor",
                         "typed scalar local declarations and straight-line rebinding",
                         "integer comparisons","boolean logic","braced if/else","explicit returns"],
             **shared,"automatic_apply_supported":True,
             "apply_requirements":"Root go.mod and cgo" if lang=="go" else "Host link/load path and explicit verification command",
             "oracle":"compiled isolated original-function snapshot"}
             for lang,runtime,signature in [
                 ("go","Go 1.18+","exported int64 parameters; int64 or bool result"),
                 ("c","GCC and Python","int64_t parameters; int64_t or bool result"),
                 ("cpp","G++ and Python","int64_t parameters; int64_t or bool result"),
                 ("rust","rustc (edition 2021)","pub fn, i64 parameters; i64 or bool result"),
                 ("csharp",".NET 8 SDK","public static class/method, long parameters; long or bool result")]],
        ],
        "modes":{"preview":{"source_writes":False,"executes_legacy":False},
                 "verify":{"source_writes":False,"executes_legacy":True},
                 "apply":{"source_writes":True,"requires_verify_cmd":True,"fuzz_iterations_min":100,
                          "atomicity":"per_file","verification_contract_env":"BLOOD_ANYTHING_CUTOVER_CONTRACT"},
                 "recover":{"source_writes":"only explicit apply","conflict_policy":"block managed recovery"}},
        "unsupported_common":["arbitrary floating point","I/O and effects","unbounded loops","dynamic dispatch",
                              "unsupported language/front-end constructs"],
        "note":"Finite differential evidence and range proofs are not proof of arbitrary-program equivalence.",
    }


def project_candidates(root, file_limit=500, unit_limit=1000):
    scanned = 0
    considered = 0
    source_files_seen = 0
    directories_scanned = 0
    files_by_language = {}
    manual_files = []
    manual_count = 0
    candidates = []
    truncated = False
    for directory, dirs, names in os.walk(root, followlinks=False):
        if directories_scanned >= 2000:
            truncated = True
            break
        directories_scanned += 1
        dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS and not d.startswith(".")
                         and not (Path(directory) / d).is_symlink())
        for name in sorted(names):
            ext = Path(name).suffix.lower()
            if ext not in AUTO_EXTENSIONS and ext not in MANUAL_EXTENSIONS:
                continue
            if name.startswith("test_") or name.endswith(("_test.py", ".test.ts", ".spec.ts", ".d.ts", ".d.mts", ".test.js", ".spec.js", ".test.mjs", ".spec.mjs", "_test.go")):
                continue
            if source_files_seen >= file_limit or considered >= unit_limit:
                truncated = True
                break
            source = Path(directory) / name
            if source.is_symlink():
                continue
            relative = source.relative_to(root).as_posix()
            language = AUTO_EXTENSIONS.get(ext, MANUAL_EXTENSIONS.get(ext))
            source_files_seen += 1
            files_by_language[language] = files_by_language.get(language, 0) + 1
            if ext in MANUAL_EXTENSIONS or source.suffix not in AUTO_EXTENSIONS:
                manual_count += 1
                if len(manual_files) < 50:
                    manual_files.append({"source_file":relative,"language":language,"status":"manual_only",
                                         "reason":"no automatic frontend for this source extension",
                                         "next_tool":"register_adapter" if language in ("c","cpp","rust","csharp") else "analyze"})
                continue
            scanned += 1
            try:
                if source.stat().st_size > MAX_SOURCE:
                    raise Refusal("source exceeds static inspection budget")
                text = source.read_text(encoding="utf-8")
                functions = source_functions(source,text)
            except (OSError, SyntaxError, UnicodeError, Refusal, RecursionError, ValueError) as exc:
                candidates.append({"source_file": relative, "symbol": None,
                                   "status": "refused", "reason": str(exc)})
                continue
            for fn in functions:
                if not isinstance(fn, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    continue
                if considered >= unit_limit:
                    truncated = True
                    break
                considered += 1
                item = {"source_file": relative, "symbol": fn.name}
                try:
                    plan, _, _ = inspect(root, relative, fn.name)
                    slug = plan["unit_slug"]
                    state = safe_path(root, f".blood-anything/units/{slug}")
                    pkg = safe_path(root, f"blood/{slug}")
                    item.update({k: plan[k] for k in ("unit_id","unit_slug","domain","profile","source_sha256","automatic_apply_supported","native_integration")})
                    if state.exists() or pkg.exists():
                        item.update(status="existing_state", reason="review or resume explicitly with single-unit auto-port")
                    else:
                        item["status"] = "eligible"
                except (Refusal, OSError, SyntaxError, UnicodeError, RecursionError, ValueError) as exc:
                    item.update(status="refused", reason=str(exc))
                candidates.append(item)
            if truncated:
                break
        if truncated:
            break
    return {"profile": PROFILE, "profiles": [PROFILE, TS_PROFILE, JS_PROFILE, *sorted(NATIVE_PROFILES.values())], "files_scanned": scanned, "functions_considered": considered,
            "truncated": truncated, "file_limit": file_limit, "unit_limit": unit_limit,
            "coverage": {"source_files_seen":source_files_seen, "directories_scanned":directories_scanned,
                         "directory_limit":2000,"files_by_language":files_by_language,
                         "manual_only_files":manual_count,"manual_only_examples":manual_files,
                         "manual_rows_omitted":manual_count-len(manual_files)},
            "capabilities":autoport_capabilities(), "candidates": candidates}


def project_stage(binary, root, report, limit, iterations, timeout):
    results = []
    selected = [c for c in report["candidates"] if c["status"] == "eligible"][:limit]
    for item in selected:
        try:
            plan, fn, original = inspect(root, item["source_file"], item["symbol"])
            require(plan["source_sha256"] == item["source_sha256"], "source changed after project scan")
            result = execute(binary, root, plan, fn, original, iterations=iterations, timeout=timeout)
            # Only meaningful bounded evidence summaries here; full evidence is on disk.
            results.append({**item, "status": result["status"],
                            "gate_cases": result["gate"]["cases_matched"],
                            "fuzz_iterations": result["fuzz"]["iterations"],
                            "receipt_current": result["audit"]["receipt_current"],
                            "source_modified": result.get("source_modified",False),
                            **({"oracle_manifest":result["oracle_manifest"]} if "oracle_manifest" in result else {})})
        except (Refusal, OSError, SyntaxError, ValueError, KeyError, subprocess.SubprocessError, RecursionError) as exc:
            try:
                changed=sha(project_file(root,item["source_file"]).read_bytes())!=item["source_sha256"]
            except (Refusal,OSError):
                changed=True
            results.append({**item, "status":"failed", "reason":str(exc),"source_modified":changed})
    return results


def with_project_lock(root, action):
    lock = safe_path(root, ".blood-anything/autoport.lock")
    lock.parent.mkdir(parents=True, exist_ok=True)
    try:
        fd = os.open(lock, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
    except FileExistsError:
        raise Refusal("another autoport is active; inspect an abandoned lock before removing it")
    try:
        with os.fdopen(fd, "w") as stream:
            stream.write(str(os.getpid()))
        return action()
    finally:
        lock.unlink(missing_ok=True)


def file_plan(root, relative, limit):
    source = project_file(root, relative)
    original = source.read_bytes()
    require(len(original) <= MAX_SOURCE, "source exceeds static inspection budget")
    text = original.decode("utf-8")
    nodes = source_functions(source,text)
    entries, refused = [], []
    names = sorted({n.name for n in nodes if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef))})
    require(len(names) <= 1000, "source exceeds function scan budget")
    for name in names:
        try:
            plan, fn, data = inspect(root, relative, name)
            require(data == original, "source changed during preview")
            entries.append((plan, fn))
        except Refusal as exc:
            refused.append({"symbol": name, "reason": str(exc)})
    require(len(entries) <= limit, "eligible functions exceed limit; increase limit explicitly")
    require(source.read_bytes() == original, "source changed during preview")
    slugs = [p["unit_slug"] for p, _ in entries]
    require(len(slugs) == len(set(slugs)), "autoport slug collision")
    return entries, refused, original


def require_file_unlifted(root, relative):
    """Do not stack a new file transaction on any active backup for that file."""
    units = safe_path(root, ".blood-anything/units")
    if not units.exists():
        return
    for directory in sorted(units.iterdir()):
        if not directory.is_dir():
            continue
        backup = safe_path(root, directory.relative_to(root) / "lift-backup.json")
        if backup.is_file():
            payload = json.loads(backup.read_text(encoding="utf-8"))
            require(payload.get("source_file") != relative,
                    f"source has an active rollback backup at {backup.relative_to(root)}")


def require_resumable(root, plan):
    slug = plan["unit_slug"]
    state = safe_path(root, f".blood-anything/units/{slug}")
    package = safe_path(root, f"blood/{slug}")
    if not state.exists() and not package.exists():
        return
    marker = safe_path(root, state.relative_to(root) / "autoport.json")
    port = safe_path(root, package.relative_to(root) / "port.blood")
    identity = {k: plan[k] for k in ("profile", "unit_id", "source_sha256", "generated_sha256")}
    identity["schema_version"] = VERSION
    require(marker.is_file() and json.loads(marker.read_text(encoding="utf-8")) == identity,
            f"unit {slug} has manual, stale or partial migration state")
    require(port.is_file() and sha(port.read_bytes()) == plan["generated_sha256"],
            f"unit {slug} has a missing or edited generated port")


def apply_file(binary, root, entries, original, verify_cmd, iterations, timeout):
    require(entries, "no eligible functions in file")
    require(all(p.get("automatic_apply_supported",True) for p,_ in entries), "file contains native ports with unmet integration requirements")
    require(verify_cmd and iterations >= 100, "file apply requires at least 100 fuzz iterations and a verification command")
    require_file_unlifted(root, entries[0][0]["source_file"])
    for plan, _ in entries:
        require_resumable(root, plan)
    verified, guards = [], []
    for plan, fn in entries:
        slug = plan["unit_slug"]
        state = safe_path(root, f".blood-anything/units/{slug}")
        package = safe_path(root, f"blood/{slug}")
        report = execute(binary, root, plan, fn, original, iterations=iterations,
                         timeout=timeout, resume=state.exists() or package.exists())
        verified.append({"unit_slug": slug, "profile": plan["profile"], "gate": report["gate"],
                         "fuzz": report["fuzz"], "audit": report["audit"]})
        guards.append((plan, fn, report["wrapper_file"]))
    # Audit every receipt again once all units are staged. No legacy edits
    # are made until every port and its shared workspace evidence are current.
    for (plan, _, _), report in zip(guards, verified):
        slug = plan["unit_slug"]
        require(sha(safe_path(root, f"blood/{slug}/port.blood").read_bytes()) == plan["generated_sha256"], "generated port changed")
        audit = run_json(binary, root, "audit", slug, "--json", timeout=timeout)
        require(audit.get("integrity_ok") is True and audit.get("receipt_current") is True, "staged receipt is stale")
        receipt = json.loads((root / ".blood-anything/manifest.lock").read_text())["units"][slug]["gate_receipt"]
        require(receipt["evidence_sha256"] == report["fuzz"]["receipt_evidence_sha256"], "staged fuzz receipt changed")
    result = apply_guard_group(root, guards, original, verify_cmd, timeout)
    return {**result, "verified_units": verified, "source_modified": True,
            "receipt_note": "source changed by grouped guarded cut-over; receipts describe pre-cut-over evidence"}


def file_main(argv):
    if "--" in argv:
        i = argv.index("--")
        verify_cmd, argv = argv[i+1:], argv[:i]
    else:
        verify_cmd = []
    p = argparse.ArgumentParser(description="Preview or atomically apply all eligible functions in one source file")
    p.add_argument("--file", action="store_true", required=True)
    p.add_argument("project_root", type=Path)
    p.add_argument("source_file")
    p.add_argument("--bin", default="blood-anything")
    p.add_argument("--apply", action="store_true")
    p.add_argument("--limit", type=int, default=10)
    p.add_argument("--iterations", type=int, default=100)
    p.add_argument("--timeout", type=int, default=300)
    args = p.parse_args(argv)
    try:
        require(1 <= args.limit <= 100 and 1 <= args.iterations <= 100000 and args.timeout > 0, "invalid file transaction budget")
        require(bool(verify_cmd) == args.apply, "file apply requires an explicit verification command after --")
        root = args.project_root.resolve(strict=True)
        def run():
            entries, refused, original = file_plan(root, args.source_file, args.limit)
            result = {"status": "preview", "source_file": args.source_file, "source_sha256": sha(original),
                      "eligible": [{k: plan[k] for k in ("symbol", "unit_slug", "profile", "automatic_apply_supported")} for plan, _ in entries],
                      "refused": refused, "source_modified": False}
            if args.apply:
                binary = shutil.which(args.bin) or (str(Path(args.bin).resolve()) if Path(args.bin).is_file() else None)
                require(binary, "blood-anything CLI not found")
                result.update(apply_file(Path(binary).resolve(), root, entries, original, verify_cmd, args.iterations, args.timeout))
            return result
        print(json.dumps(with_project_lock(root, run) if args.apply else run(), ensure_ascii=False, indent=2))
        return 0
    except (Refusal, OSError, SyntaxError, ValueError, KeyError, subprocess.SubprocessError, RecursionError) as exc:
        print(json.dumps({"status": "refused", "reason": str(exc)}, ensure_ascii=False))
        return 1


def project_apply(binary, root, report, limit, verify_cmd, iterations, timeout):
    """Bounded, fail-fast sequence of complete file transactions, not global atomicity."""
    require(not report["truncated"], "project scan truncated; apply requires a complete bounded inventory")
    require(verify_cmd and iterations >= 100, "project apply requires at least 100 fuzz iterations and a verification command")
    paths = sorted({c["source_file"] for c in report["candidates"] if c["status"] in ("eligible", "existing_state")})
    selected, skipped, results = [], [], []
    remaining = limit
    for relative in paths:
        try:
            entries, refused, original = file_plan(root, relative, 100)
            if not entries:
                continue
            if len(entries) > remaining:
                skipped.append({"source_file": relative, "reason": "whole file exceeds remaining unit budget", "units": len(entries)})
                continue
            require(all(p.get("automatic_apply_supported",True) for p,_ in entries), "file contains native ports with unmet integration requirements; use --verify")
            require_file_unlifted(root, relative)
            for plan, _ in entries:
                require_resumable(root, plan)
            selected.append((relative, entries, refused, original))
            remaining -= len(entries)
        except (Refusal, OSError, ValueError, SyntaxError, KeyError) as exc:
            skipped.append({"source_file": relative, "reason": str(exc)})
    slugs = [p["unit_slug"] for _, entries, _, _ in selected for p, _ in entries]
    require(len(slugs) == len(set(slugs)), "project autoport slug collision; rename colliding source paths or symbols")
    failed = False
    for relative, entries, refused, original in selected:
        try:
            require(project_file(root, relative).read_bytes() == original, "source changed since project preflight")
            result = apply_file(binary, root, entries, original, verify_cmd, iterations, timeout)
            results.append({"source_file": relative, "refused": refused, **result})
        except (Refusal, OSError, ValueError, KeyError, subprocess.SubprocessError) as exc:
            try:
                changed = project_file(root, relative).read_bytes() != original
            except (Refusal, OSError):
                changed = True
            results.append({"source_file": relative, "status": "failed", "reason": str(exc), "source_modified": changed})
            failed = True
            break
    applied = [r for r in results if r["status"] == "applied"]
    return {"status": "partial" if failed or skipped else "applied" if applied else "nothing_to_apply",
            "results": results, "applied_files": len(applied), "applied_units": sum(len(r["unit_slugs"]) for r in applied),
            "skipped_files": skipped, "unattempted_files": [r[0] for r in selected[len(results):]],
            "rollback_anchors": [{"source_file":r["source_file"],"unit_slug":r["rollback_anchor"]} for r in applied],
            "source_modified": any(r.get("source_modified") for r in results), "atomicity":"per_file"}


def recovery_inventory(root, limit):
    units = safe_path(root, ".blood-anything/units")
    report = []
    if not units.exists():
        return report
    directories = sorted(d for d in units.iterdir() if d.is_dir())
    require(len(directories) <= 1000, "recovery inventory exceeds unit directory budget")
    for directory in directories:
        anchor = directory.name
        path = safe_path(root, directory.relative_to(root) / "lift-backup.json")
        if not path.is_file():
            continue
        row = {"rollback_anchor": anchor, "backup_file": path.relative_to(root).as_posix()}
        marker = safe_path(root, directory.relative_to(root) / "autoport.json")
        try:
            require(path.stat().st_size <= 8 * MAX_SOURCE, "rollback backup exceeds inspection budget")
            backup = json.loads(path.read_text(encoding="utf-8"))
            require(isinstance(backup.get("source_file"), str), "invalid rollback source path")
            row["source_file"] = backup["source_file"]
            if not marker.is_file():
                report.append({**row, "status": "manual", "reason": "not managed by automatic porting"})
                continue
            members = backup.get("unit_slugs", [anchor])
            require(isinstance(members, list) and members and members[0] == anchor
                    and len(members) <= 100 and all(isinstance(s, str) and re.fullmatch(r"[a-z0-9_]+", s) for s in members)
                    and len(members) == len(set(members)) and backup.get("rollback_anchor", anchor) == anchor,
                    "invalid automatic rollback group")
            row["unit_slugs"] = members
            original = backup["original"].encode("utf-8")
            require(sha(original) == backup["before_sha256"], "rollback original hash mismatch")
            for slug in members:
                unit_marker = safe_path(root, f".blood-anything/units/{slug}/autoport.json")
                metadata = json.loads(unit_marker.read_text(encoding="utf-8"))
                require(metadata.get("profile") in (PROFILE, TS_PROFILE, JS_PROFILE, *NATIVE_PROFILES.values())
                        and metadata.get("schema_version") == VERSION
                        and metadata.get("source_sha256") == backup["before_sha256"]
                        and metadata.get("unit_id", "").startswith(row["source_file"] + "::")
                        and slug_for(metadata["unit_id"]) == slug,
                        "rollback group does not match automatic port identities")
            source = project_file(root, row["source_file"])
            require(sha(source.read_bytes()) == backup["after_sha256"],
                    "source changed since cut-over; refusing to overwrite edits")
            row.update(status="ready", before_sha256=backup["before_sha256"], after_sha256=backup["after_sha256"])
        except (Refusal, OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
            row.update(status="conflict", reason=str(exc))
        report.append(row)
    managed = [r for r in report if r["status"] != "manual"]
    require(len(managed) <= limit, "automatic rollback inventory exceeds limit; increase limit explicitly")
    # Stacked backups for the same file require a person to choose recovery order.
    seen = {}
    for row in report:
        source = row.get("source_file")
        if source:
            seen.setdefault(source, []).append(row)
    for group in seen.values():
        if len(group) > 1:
            for row in group:
                if row["status"] != "manual":
                    row.update(status="conflict", reason="multiple active rollback backups point to this file")
    return report


def recover_project(binary, root, inventory, timeout):
    if any(r["status"] == "conflict" for r in inventory):
        return {"status": "blocked", "source_modified": False, "rolled_back": [], "inventory": inventory}
    ready = [r for r in inventory if r["status"] == "ready"]
    results = []
    for row in ready:
        try:
            source = project_file(root, row["source_file"])
            require(sha(source.read_bytes()) == row["after_sha256"], "source changed after recovery preflight")
            result = run_json(binary, root, "rollback", row["rollback_anchor"], timeout=timeout)
            require(result.get("rolled_back") is True and sha(source.read_bytes()) == row["before_sha256"]
                    and not safe_path(root, row["backup_file"]).exists(), "rollback did not restore exact source")
            results.append({**row, "status":"rolled_back"})
        except (Refusal, OSError, ValueError, KeyError, subprocess.SubprocessError) as exc:
            try:
                changed = sha(project_file(root, row["source_file"]).read_bytes()) != row["after_sha256"]
            except (Refusal, OSError):
                changed = True
            results.append({**row, "status":"failed", "reason":str(exc), "source_modified":changed})
            break
    rolled = [r for r in results if r["status"] == "rolled_back"]
    return {"status": "partial" if len(rolled) != len(ready) else "recovered" if rolled else "nothing_to_recover",
            "source_modified": bool(rolled) or any(r.get("source_modified") for r in results), "rolled_back": rolled, "results": results, "inventory": inventory,
            "unattempted": [r["rollback_anchor"] for r in ready[len(results):]], "atomicity":"per_file"}


def recover_main(argv):
    p = argparse.ArgumentParser(description="Discover automatic rollback anchors and optionally restore all unchanged files")
    p.add_argument("--recover-project", action="store_true", required=True)
    p.add_argument("project_root", type=Path)
    p.add_argument("--bin", default="blood-anything")
    p.add_argument("--apply", action="store_true")
    p.add_argument("--limit", type=int, default=100)
    p.add_argument("--timeout", type=int, default=300)
    args = p.parse_args(argv)
    try:
        require(1 <= args.limit <= 100 and args.timeout > 0, "invalid recovery budget")
        root = args.project_root.resolve(strict=True)
        require(root.is_dir(), "project root is not a directory")
        def recover():
            inventory = recovery_inventory(root, args.limit)
            if args.apply:
                binary = shutil.which(args.bin) or (str(Path(args.bin).resolve()) if Path(args.bin).is_file() else None)
                require(binary, "blood-anything CLI not found")
                return recover_project(Path(binary).resolve(), root, inventory, args.timeout)
            return {"status":"preview", "source_modified":False, "inventory":inventory,
                    "ready":sum(r["status"]=="ready" for r in inventory),
                    "conflicts":sum(r["status"]=="conflict" for r in inventory)}
        report = with_project_lock(root, recover) if args.apply else recover()
        print(json.dumps(report, ensure_ascii=False, indent=2))
        return int(report["status"] in ("partial", "blocked"))
    except (Refusal, OSError, ValueError, KeyError, subprocess.SubprocessError) as exc:
        print(json.dumps({"status":"refused","reason":str(exc)}, ensure_ascii=False))
        return 1


def project_main(argv):
    if "--" in argv:
        i = argv.index("--")
        verify_cmd, argv = argv[i+1:], argv[:i]
    else:
        verify_cmd = []
    p = argparse.ArgumentParser(description="Discover and stage supported automatic scalar ports across a project")
    p.add_argument("--project", action="store_true", required=True)
    p.add_argument("project_root", type=Path)
    p.add_argument("--bin", default="blood-anything")
    modes = p.add_mutually_exclusive_group()
    modes.add_argument("--verify", action="store_true")
    modes.add_argument("--apply", action="store_true")
    p.add_argument("--limit", type=int, default=10, help="maximum supported units to verify or apply (1–100)")
    p.add_argument("--iterations", type=int, default=100)
    p.add_argument("--timeout", type=int, default=300)
    args = p.parse_args(argv)
    try:
        require(1 <= args.limit <= 100, "limit must be 1–100")
        require(bool(verify_cmd) == args.apply, "project apply requires an explicit verification command after --")
        require(1 <= args.iterations <= 100_000 and args.timeout > 0, "invalid verification budget")
        root = args.project_root.resolve(strict=True)
        require(root.is_dir(), "project root is not a directory")
        report = project_candidates(root)
        counts = {s:sum(c["status"] == s for c in report["candidates"])
                  for s in ("eligible", "refused", "existing_state")}
        report.update(status="preview", counts=counts, source_modified=False)
        if args.apply:
            binary = shutil.which(args.bin) or (str(Path(args.bin).resolve()) if Path(args.bin).is_file() else None)
            require(binary, "blood-anything CLI not found")
            def locked_apply():
                current = project_candidates(root)
                returned = project_apply(Path(binary).resolve(), root, current, args.limit, verify_cmd, args.iterations, args.timeout)
                current_counts = {s:sum(c["status"] == s for c in current["candidates"])
                                  for s in ("eligible", "refused", "existing_state")}
                return {**current, "counts": current_counts, **returned}
            report.update(with_project_lock(root, locked_apply))
        elif args.verify:
            binary = shutil.which(args.bin) or (str(Path(args.bin).resolve()) if Path(args.bin).is_file() else None)
            require(binary, "blood-anything CLI not found")
            results = with_project_lock(root, lambda: project_stage(Path(binary).resolve(), root, report,
                                         args.limit, args.iterations, args.timeout))
            failures = sum(r["status"] == "failed" for r in results)
            report.update(status="partial" if failures else ("verified" if results else "nothing_to_verify"),
                          attempted=len(results), verified=len(results)-failures, failed=failures,
                          results=results, source_modified=any(r["source_modified"] for r in results),
                          eligible_remaining=max(0,counts["eligible"]-len(results)))
        # "applied" means selected supported units, never complete project coverage.
        report["coverage"]["refused_candidates"] = report["counts"]["refused"]
        report["coverage"]["complete_automatic_port_claim"] = False
        report["coverage"]["automatic_apply_unavailable"]=sum(c.get("automatic_apply_supported") is False for c in report["candidates"])
        report["coverage"]["partial_frontend_coverage"] = bool(report["coverage"]["manual_only_files"] or
                                                                 report["counts"]["refused"] or report["truncated"])
        # Keep agent responses bounded while retaining aggregate counts and all
        # attempted results. Eligible candidates first make the preview actionable.
        candidates = report["candidates"]
        candidates.sort(key=lambda c: c["status"] != "eligible")
        report["candidates"] = candidates[:max(50, args.limit)]
        report["candidate_rows_omitted"] = len(candidates) - len(report["candidates"])
        print(json.dumps(report, ensure_ascii=False, indent=2))
        return int(report["status"] == "partial")
    except (Refusal, OSError, ValueError, KeyError, subprocess.SubprocessError) as exc:
        print(json.dumps({"status":"refused","reason":str(exc)}, ensure_ascii=False))
        return 1


def main(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    # The embedded CLI prepends --bin; mode switches only before the
    # verification command separator, never inside a verification command.
    options = argv[:argv.index("--") if "--" in argv else len(argv)]
    if "--recover-project" in options:
        return recover_main(argv)
    if "--file" in options:
        return file_main(argv)
    if "--project" in options:
        return project_main(argv)
    verify_cmd = []
    if "--" in argv:
        i = argv.index("--")
        verify_cmd, argv = argv[i + 1:], argv[:i]
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("project_root", type=Path)
    p.add_argument("source_file")
    p.add_argument("symbol")
    p.add_argument("--bin", default="blood-anything", help="existing CLI binary")
    modes = p.add_mutually_exclusive_group()
    modes.add_argument("--verify", action="store_true", help="record, bridge, gate, fuzz and audit (executes trusted project code)")
    modes.add_argument("--apply", action="store_true", help="verify and insert guarded dispatch; requires -- <verification command>")
    p.add_argument("--resume", action="store_true", help="reuse matching generated, unmodified autoport state")
    p.add_argument("--iterations", type=int, default=100)
    p.add_argument("--timeout", type=int, default=300, help="per subprocess timeout in seconds")
    args = p.parse_args(argv)
    try:
        root = args.project_root.resolve(strict=True)
        require(root.is_dir(), "project root is not a directory")
        require(args.timeout > 0, "timeout must be positive")
        require(args.apply or not verify_cmd, "verification command is only used with --apply")
        require(args.verify or args.apply or not args.resume, "--resume needs --verify or --apply")
        plan, fn, original = inspect(root, args.source_file, args.symbol)
        if not args.verify and not args.apply:
            result = {"status": "preview", **plan, "source_modified": False}
        else:
            binary = shutil.which(args.bin) or (str(Path(args.bin).resolve()) if Path(args.bin).is_file() else None)
            require(binary, "blood-anything CLI not found")
            result = with_project_lock(root, lambda: execute(Path(binary).resolve(), root, plan, fn, original,
                                       apply=args.apply, verify_cmd=verify_cmd, iterations=args.iterations,
                                       timeout=args.timeout, resume=args.resume))
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0
    except (Refusal, OSError, SyntaxError, ValueError, KeyError, subprocess.SubprocessError, RecursionError) as exc:
        print(json.dumps({"status": "refused", "reason": str(exc)}, ensure_ascii=False))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
