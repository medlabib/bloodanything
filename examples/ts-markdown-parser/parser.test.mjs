import assert from "node:assert/strict";
import { renderMarkdown } from "./parser.ts";

const r1 = renderMarkdown("# Hello\n\nWorld <1> & 2", "cfg_wrap.json");
assert.equal(r1, '<article data-ts="set">doc:<h1>Hello</h1><p>World &lt;1&gt; &amp; 2</p></article>');

const r2 = renderMarkdown("## Sub\nLine", "cfg_plain.json");
assert.equal(r2, "note:<h2>Sub</h2><p>Line</p>");

console.log("ts-markdown-parser tests passed");
