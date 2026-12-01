use realworld::{AuthContext, QueryRequest, Runtime};
use serde_json::Value;
use std::error::Error as StdError;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

type CliResult<T> = Result<T, Box<dyn StdError>>;

fn main() {
    if let Err(error) = run() {
        eprintln!("错误：{error}");
        std::process::exit(2);
    }
}

fn run() -> CliResult<()> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let Some((db, actor)) = parse_args(&args)? else {
        print_help()?;
        return Ok(());
    };
    let runtime = Runtime::open_read_only(db)?;
    let request = actor
        .map(QueryRequest::actor)
        .unwrap_or_else(QueryRequest::research);
    let view = runtime.read(request, AuthContext::ResearcherReadOnly)?;
    write_json(&serde_json::to_value(view)?)
}

fn parse_args(args: &[OsString]) -> Result<Option<(PathBuf, Option<String>)>, String> {
    if args.is_empty() || (args.len() == 1 && args[0] == "--help") {
        return Ok(None);
    }
    let mut db = None;
    let mut actor = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].to_str() {
            Some("--db") if db.is_none() => {
                index += 1;
                if index >= args.len() {
                    return Err("--db 缺少路径".to_owned());
                }
                db = Some(PathBuf::from(&args[index]));
            }
            Some("--actor") if actor.is_none() => {
                index += 1;
                if index >= args.len() {
                    return Err("--actor 缺少主体 id".to_owned());
                }
                actor = Some(
                    args[index]
                        .to_str()
                        .ok_or_else(|| "主体 id 必须是 UTF-8 字符".to_owned())?
                        .to_owned(),
                );
            }
            Some(flag) => return Err(format!("未知参数 {flag}")),
            None => return Err("参数必须是 UTF-8 字符".to_owned()),
        }
        index += 1;
    }
    Ok(Some((
        db.ok_or_else(|| "缺少必需参数 --db".to_owned())?,
        actor,
    )))
}

fn print_help() -> CliResult<()> {
    io::stdout().write_all(
        "RealWorld WP2 Research CLI\n\n用法：\n  research_cli --db <现有数据库路径>\n  research_cli --db <现有数据库路径> --actor <主体 id>\n\n身份由可信宿主固定为 ResearcherReadOnly；不接受 --role。\n".as_bytes(),
    )?;
    Ok(())
}

fn write_json(value: &Value) -> CliResult<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    io::stdout().write_all(&bytes)?;
    Ok(())
}
