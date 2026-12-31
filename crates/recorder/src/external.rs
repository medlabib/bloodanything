//! Explicit, language-neutral JSONL oracle protocol for native migration adapters.
use super::RecorderError;
use blood_anything_core::{CanonicalValue,CaseSource,RecordedCase,RecordedOutcome,UnitConfig};
use serde_json::Value;
use std::{io::{BufRead,BufReader,Read,Write},path::Path,process::{Child,ChildStdin,ChildStdout,Command,Stdio}};

pub fn parse_outcome(value: &Value) -> Result<RecordedOutcome,RecorderError> {
    match value.get("status").and_then(Value::as_str) {
        Some("return") => value.get("v").map(|v|RecordedOutcome::Return(CanonicalValue::from_json(v)))
            .ok_or_else(||RecorderError::Failed("oracle return must include v".into())),
        Some("throw") => match (value.get("t").and_then(Value::as_str),value.get("m").and_then(Value::as_str)) {
            (Some(t),Some(m)) => Ok(RecordedOutcome::Throw{error_type:t.into(),message:m.into()}),
            _ => Err(RecorderError::Failed("oracle throw requires t and m strings".into())),
        },
        _ => Err(RecorderError::Failed("unknown oracle response status".into())),
    }
}

pub struct ExternalOracle { child:Child, stdin:ChildStdin, stdout:BufReader<ChildStdout> }
impl ExternalOracle {
    pub fn spawn(root:&Path,unit:&UnitConfig,fn_name:&str)->Result<Self,RecorderError> {
        let cmd=unit.oracle_cmd.as_ref().filter(|c|!c.is_empty()).ok_or_else(||RecorderError::Failed("register a JSONL oracle_cmd".into()))?;
        let mut child=Command::new(&cmd[0]).args(&cmd[1..]).env("BA_FUNCTION",fn_name)
            .current_dir(root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
        let stdin=child.stdin.take().ok_or_else(||RecorderError::Failed("oracle stdin missing".into()))?;
        let stdout=BufReader::new(child.stdout.take().ok_or_else(||RecorderError::Failed("oracle stdout missing".into()))?);
        Ok(Self{child,stdin,stdout})
    }
    pub fn call(&mut self,args:&[CanonicalValue])->Result<RecordedOutcome,RecorderError> {
        let args=args.iter().map(CanonicalValue::to_json).collect::<Vec<_>>();
        serde_json::to_writer(&mut self.stdin,&args)?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;
        const MAX_REPLY:usize=8*1024*1024;
        let mut line=Vec::new();
        let size=(&mut self.stdout).take((MAX_REPLY+1) as u64).read_until(b'\n',&mut line)?;
        if size==0 {return Err(RecorderError::Failed("oracle exited before replying".into()));}
        if size>MAX_REPLY || line.last()!=Some(&b'\n') {
            return Err(RecorderError::Failed("oracle response exceeded size budget or was not newline-terminated".into()));
        }
        parse_outcome(&serde_json::from_slice(&line)?)
    }
}
impl Drop for ExternalOracle {fn drop(&mut self){let _=self.child.kill();let _=self.child.wait();}}

pub fn record_inputs(root:&Path,unit:&UnitConfig,raw:&str,max_cases:usize)->Result<Vec<RecordedCase>,RecorderError> {
    let mut oracle=ExternalOracle::spawn(root,unit,&unit.symbol)?;
    let mut cases=Vec::new();
    for line in raw.lines().filter(|l|!l.trim().is_empty()).take(max_cases) {
        let v:Value=serde_json::from_str(line)?;
        if v.get("fn").and_then(Value::as_str)!=Some(unit.symbol.as_str()) {
            return Err(RecorderError::Failed("input fn must match external contract symbol".into()));
        }
        let args=v.get("args").and_then(Value::as_array).ok_or_else(||RecorderError::Failed("input args must be an array".into()))?;
        if args.len()!=unit.functions[0].params.len() {return Err(RecorderError::Failed("input argument count differs from contract".into()));}
        let args=args.iter().map(CanonicalValue::from_json).collect::<Vec<_>>();
        let outcome=oracle.call(&args)?;
        cases.push(RecordedCase{case_id:format!("external_{:04}",cases.len()),source:CaseSource::UserInputs,fn_name:unit.symbol.clone(),
            args_before:args,args_after:None,outcome,stdout:String::new(),stderr:String::new(),effect_span:(0,0)});
    }
    Ok(cases)
}

#[cfg(test)] mod tests {
    use super::*;
    use serde_json::json;
    #[test] fn strict_response_protocol() {
        assert_eq!(parse_outcome(&json!({"status":"return","v":123})).unwrap(),RecordedOutcome::Return(CanonicalValue::Int(123)));
        assert!(parse_outcome(&json!({"status":"return"})).is_err());
        assert!(parse_outcome(&json!({"status":"oops"})).is_err());
        assert!(parse_outcome(&json!({"status":"throw","t":"Error"})).is_err());
    }
}
