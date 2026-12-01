use realworld::{AuthContext, Runtime};
use serde_json::{Value, json};
use std::error::Error as StdError;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

type CliResult<T> = Result<T, Box<dyn StdError>>;

#[derive(Debug)]
struct CliError(String);

impl std::fmt::Display for CliError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl StdError for CliError {}

enum Command {
    Demo { db: PathBuf, trace: PathBuf },
    Status { db: PathBuf },
    Events { db: PathBuf },
    Replay { db: PathBuf },
    SqliteInfo { db: PathBuf },
}

fn main() {
    if let Err(error) = run_cli() {
        eprintln!("错误：{error}");
        std::process::exit(2);
    }
}

fn run_cli() -> CliResult<()> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let Some(command) = parse_args(&args).map_err(CliError)? else {
        print_help()?;
        return Ok(());
    };

    match command {
        Command::Demo { db, trace } => run_demo(&db, &trace),
        Command::Status { db } => run_open_command(&db, OpenCommand::Status),
        Command::Events { db } => run_open_command(&db, OpenCommand::Events),
        Command::Replay { db } => run_open_command(&db, OpenCommand::Replay),
        Command::SqliteInfo { db } => run_open_command(&db, OpenCommand::SqliteInfo),
    }
}

fn parse_args(args: &[OsString]) -> Result<Option<Command>, String> {
    if args.is_empty() {
        return Ok(None);
    }

    let command = args[0]
        .to_str()
        .ok_or_else(|| "命令名称必须是 UTF-8 字符".to_owned())?;
    if command == "--help" || command == "-h" || command == "help" {
        if args.len() != 1 {
            return Err("help 不接受其他参数".to_owned());
        }
        return Ok(None);
    }

    let mut db = None;
    let mut trace = None;
    let mut index = 1;
    while index < args.len() {
        let flag = args[index]
            .to_str()
            .ok_or_else(|| "参数名必须是 UTF-8 字符".to_owned())?;
        index += 1;
        if index >= args.len() {
            return Err(format!("参数 {flag} 缺少路径"));
        }
        let value = PathBuf::from(&args[index]);
        index += 1;

        match flag {
            "--db" if db.is_none() => db = Some(value),
            "--trace" if trace.is_none() => trace = Some(value),
            "--db" => return Err("--db 只能指定一次".to_owned()),
            "--trace" => return Err("--trace 只能指定一次".to_owned()),
            _ => return Err(format!("未知参数 {flag}")),
        }
    }

    let db = db.ok_or_else(|| "缺少必需参数 --db".to_owned())?;
    let command = match command {
        "demo" => Command::Demo {
            db,
            trace: trace.ok_or_else(|| "demo 缺少必需参数 --trace".to_owned())?,
        },
        "status" => Command::Status {
            db: require_no_trace(db, trace)?,
        },
        "events" => Command::Events {
            db: require_no_trace(db, trace)?,
        },
        "replay" => Command::Replay {
            db: require_no_trace(db, trace)?,
        },
        "sqlite-info" => Command::SqliteInfo {
            db: require_no_trace(db, trace)?,
        },
        other => return Err(format!("未知命令 {other}")),
    };

    Ok(Some(command))
}

fn require_no_trace(db: PathBuf, trace: Option<PathBuf>) -> Result<PathBuf, String> {
    if trace.is_some() {
        Err("只有 demo 命令接受 --trace".to_owned())
    } else {
        Ok(db)
    }
}

fn print_help() -> CliResult<()> {
    let help = concat!(
        "RealWorld WP1 本机研究 CLI（可信宿主工具；不调用外部模型）\n\n",
        "用法：\n",
        "  realworld demo --db <新数据库路径> --trace <新 JSON 路径>\n",
        "  realworld status --db <现有数据库路径>\n",
        "  realworld events --db <现有数据库路径>\n",
        "  realworld replay --db <现有数据库路径>\n",
        "  realworld sqlite-info --db <现有数据库路径>\n\n",
        "status/events/replay/sqlite-info 都会调用 Runtime::open。重开会安全地将世界持久化为 PAUSED，\n",
        "并使旧 run_epoch 失效；这些命令不是无副作用观察器。它们仅供可信本机研究使用，\n",
        "不代表 WP2 玩家权限 CLI。demo 固定运行隔离的 GOLD-MOVE，不启动其他 NPC 任务。\n",
    );
    io::stdout().lock().write_all(help.as_bytes())?;
    Ok(())
}

enum OpenCommand {
    Status,
    Events,
    Replay,
    SqliteInfo,
}

fn run_open_command(db: &Path, command: OpenCommand) -> CliResult<()> {
    eprintln!(
        "说明：Runtime::open 将安全重开为 PAUSED 并使旧 run_epoch 失效；本命令会改变持久控制状态。"
    );
    let runtime = Runtime::open(db)?;
    let output = match command {
        OpenCommand::Status => {
            let status = runtime.status()?;
            json!({
                "head_seq": status.head_seq.to_string(),
                "sim_time_ms": status.sim_time_ms.to_string(),
                "run_epoch": status.run_epoch.to_string(),
                "writer_generation": status.writer_generation.to_string(),
                "run_state": status.run_state,
            })
        }
        OpenCommand::Events => {
            let auth = AuthContext::ResearcherReadOnly;
            json!(runtime.event_log(&auth)?)
        }
        OpenCommand::Replay => {
            let auth = AuthContext::ResearcherReadOnly;
            runtime.replay(&auth)?
        }
        OpenCommand::SqliteInfo => runtime.sqlite_info()?,
    };
    write_stdout_json(&output)
}

fn run_demo(db: &Path, trace_path: &Path) -> CliResult<()> {
    if db.exists() {
        return Err(Box::new(CliError(format!(
            "数据库路径已存在，拒绝覆盖：{}",
            db.display()
        ))));
    }
    if trace_path.exists() {
        return Err(Box::new(CliError(format!(
            "trace 路径已存在，拒绝覆盖：{}",
            trace_path.display()
        ))));
    }
    ensure_parent_directory(db)?;
    let mut runtime = Runtime::create(db, 1)?;
    let auth = AuthContext::Npc("npc-a".to_owned());
    let mut checkpoints = Vec::with_capacity(6);
    checkpoints.push(checkpoint(&runtime, "genesis")?);

    let binding = runtime.run()?;
    let start_key = "wp1-gold-move-a-hall-reading-room";
    let destination = "reading_room";
    let started = runtime.start_move(&auth, &binding, start_key, destination)?;
    checkpoints.push(checkpoint(&runtime, "move_started")?);

    let pause_ack = runtime.pause("user")?;
    checkpoints.push(checkpoint(&runtime, "pause_ack")?);
    drop(runtime);

    let mut runtime = Runtime::open(db)?;
    checkpoints.push(checkpoint(&runtime, "reopened")?);

    let active_binding = runtime.run()?;
    let task_id = started
        .task_id
        .as_deref()
        .ok_or_else(|| CliError("MOVE start ack 没有返回 task_id".to_owned()))?;
    let completed = runtime.complete_move(&active_binding, task_id)?;
    checkpoints.push(checkpoint(&runtime, "move_completed")?);

    let duplicate = runtime.start_move(&auth, &active_binding, start_key, destination)?;
    if duplicate.event_seq != started.event_seq
        || duplicate.event_id != started.event_id
        || duplicate.task_id != started.task_id
        || !duplicate.idempotent_replay
    {
        return Err(Box::new(CliError(
            "GOLD-MOVE 同 key 重试没有返回原 ack".to_owned(),
        )));
    }
    checkpoints.push(checkpoint(&runtime, "duplicate_retry")?);

    let researcher = AuthContext::ResearcherReadOnly;
    let events = runtime.event_log(&researcher)?;
    let replay = runtime.replay(&researcher)?;
    let sqlite_info = runtime.sqlite_info()?;
    let trace = json!({
        "case_id": "GOLD-MOVE",
        "kind": "gold_move",
        "fixture_version": "r1.fixture/0.1",
        "events": events,
        "checkpoints": checkpoints,
        "actual_ack": {
            "move_started": ack_value(&started),
            "pause_ack": {
                "head_seq": pause_ack.head_seq.to_string(),
                "sim_time_ms": pause_ack.sim_time_ms.to_string(),
                "run_epoch": pause_ack.run_epoch.to_string(),
            },
            "move_completed": ack_value(&completed),
            "duplicate_retry": ack_value(&duplicate),
        },
        "replay": replay,
        "sqlite_info": sqlite_info,
    });
    write_json_create_new(trace_path, &trace)?;

    let summary = json!({
        "case_id": "GOLD-MOVE",
        "checkpoints": 6,
        "database": db.to_string_lossy(),
        "trace": trace_path.to_string_lossy(),
        "started": ack_value(&started),
        "completed": ack_value(&completed),
        "duplicate_retry": ack_value(&duplicate),
    });
    write_stdout_json(&summary)
}

fn checkpoint(runtime: &Runtime, label: &str) -> CliResult<Value> {
    let status = runtime.status()?;
    let auth = AuthContext::ResearcherReadOnly;
    let state = runtime.debug_state(&auth)?;
    Ok(json!({
        "label": label,
        "head_seq": status.head_seq.to_string(),
        "sim_time_ms": status.sim_time_ms.to_string(),
        "run_epoch": status.run_epoch.to_string(),
        "run_state": status.run_state,
        "state": state,
    }))
}

fn ack_value(ack: &realworld::Ack) -> Value {
    json!({
        "event_seq": ack.event_seq.to_string(),
        "event_id": ack.event_id,
        "task_id": ack.task_id,
        "idempotent_replay": ack.idempotent_replay,
    })
}

fn ensure_parent_directory(path: &Path) -> CliResult<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn write_json_create_new(path: &Path, value: &Value) -> CliResult<()> {
    ensure_parent_directory(path)?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

fn write_stdout_json(value: &Value) -> CliResult<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    io::stdout().lock().write_all(&bytes)?;
    Ok(())
}
