use realworld::{AuthContext, BarrierChoice, NarrationRequest, QueryRequest, Runtime, StepBudget};
use serde_json::{Value, json};
use std::error::Error as StdError;
use std::io::{self, Write};
use std::path::PathBuf;

type CliResult<T> = Result<T, Box<dyn StdError>>;

#[derive(Debug)]
enum Command {
    SelfView,
    Observations {
        cursor: Option<String>,
    },
    Narrate {
        observation_id: String,
        cursor: String,
        text: String,
        source_event_refs: Vec<String>,
        claims_player_agreement: bool,
    },
    Respond {
        barrier_id: String,
        choice: BarrierChoice,
    },
    Pause,
    Step {
        max_events: u64,
        max_sim_time_ms: u64,
    },
}

#[derive(Debug)]
struct ParsedArgs {
    db: PathBuf,
    command: Command,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("错误：{error}");
        std::process::exit(2);
    }
}

fn run() -> CliResult<()> {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| "参数必须是有效 UTF-8"))
        .collect::<Result<_, _>>()?;
    let Some(parsed) = parse_args(&args)? else {
        print_help()?;
        return Ok(());
    };
    match parsed.command {
        Command::SelfView => {
            let runtime = Runtime::open_read_only(parsed.db)?;
            let view = runtime.read(QueryRequest::self_view(), AuthContext::Player)?;
            write_json(&serde_json::to_value(view)?)
        }
        Command::Observations { cursor } => {
            let runtime = Runtime::open_read_only(parsed.db)?;
            let feed = runtime.read_observation_feed(&AuthContext::Player, cursor.as_deref())?;
            write_json(&serde_json::to_value(feed)?)
        }
        Command::Narrate {
            observation_id,
            cursor,
            text,
            source_event_refs,
            claims_player_agreement,
        } => {
            let runtime = Runtime::open_read_only(parsed.db)?;
            let result = runtime.render_narration(
                &AuthContext::Player,
                &NarrationRequest {
                    observation_id,
                    public_cursor: cursor,
                    candidate_text: text,
                    claimed_source_event_refs: source_event_refs,
                    claims_player_agreement,
                },
            )?;
            write_json(&serde_json::to_value(result)?)
        }
        Command::Respond { barrier_id, choice } => {
            let mut runtime = Runtime::open(parsed.db)?;
            let ack = runtime.respond(&AuthContext::Player, &barrier_id, choice)?;
            write_json(&json!({
                "event_seq": ack.event_seq.to_string(),
                "event_id": ack.event_id,
                "task_id": ack.task_id,
                "idempotent_replay": ack.idempotent_replay
            }))
        }
        Command::Pause => {
            let mut runtime = Runtime::open(parsed.db)?;
            let ack = runtime.pause("user")?;
            write_json(&json!({
                "head_seq": ack.head_seq.to_string(),
                "sim_time_ms": ack.sim_time_ms.to_string(),
                "run_epoch": ack.run_epoch.to_string()
            }))
        }
        Command::Step {
            max_events,
            max_sim_time_ms,
        } => {
            let mut runtime = Runtime::open(parsed.db)?;
            let outcome = runtime.step(
                &AuthContext::Player,
                StepBudget::new(max_events, max_sim_time_ms)?,
            )?;
            write_json(&serde_json::to_value(outcome)?)
        }
    }
}

fn parse_args(args: &[String]) -> Result<Option<ParsedArgs>, String> {
    if args.is_empty() || args == ["--help"] {
        return Ok(None);
    }
    let mut db = None;
    let mut command = Command::SelfView;
    let mut observation_cursor = None;
    let mut narration_observation = None;
    let mut narration_cursor = None;
    let mut narration_text = None;
    let mut narration_sources = Vec::new();
    let mut claims_player_agreement = false;
    let mut response_barrier = None;
    let mut response_choice = None;
    let mut pause_requested = false;
    let mut step_requested = false;
    let mut max_events = 128;
    let mut max_sim_time_ms = 3_600_000;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--db" => {
                db = Some(PathBuf::from(required(args, &mut index, "--db")?));
            }
            "--observations" => {
                if narration_observation.is_some()
                    || response_barrier.is_some()
                    || pause_requested
                    || step_requested
                {
                    return Err("不能组合多个 Player 操作".into());
                }
                command = Command::Observations {
                    cursor: observation_cursor.clone(),
                };
            }
            "--cursor" => {
                let value = required(args, &mut index, "--cursor")?;
                if narration_observation.is_some() {
                    narration_cursor = Some(value);
                } else {
                    observation_cursor = Some(value);
                }
            }
            "--narrate" => {
                if response_barrier.is_some() || pause_requested || step_requested {
                    return Err("不能组合多个 Player 操作".into());
                }
                narration_observation = Some(required(args, &mut index, "--narrate")?);
            }
            "--text" => narration_text = Some(required(args, &mut index, "--text")?),
            "--source-event-ref" => {
                narration_sources.push(required(args, &mut index, "--source-event-ref")?);
            }
            "--claims-player-agreement" => claims_player_agreement = true,
            "--respond" => {
                if narration_observation.is_some() || pause_requested || step_requested {
                    return Err("不能组合多个 Player 操作".into());
                }
                response_barrier = Some(required(args, &mut index, "--respond")?);
            }
            "--choice" => response_choice = Some(required(args, &mut index, "--choice")?),
            "--pause" => {
                if narration_observation.is_some() || response_barrier.is_some() || step_requested {
                    return Err("不能组合多个 Player 操作".into());
                }
                pause_requested = true;
            }
            "--step" => {
                if narration_observation.is_some() || response_barrier.is_some() || pause_requested
                {
                    return Err("不能组合多个 Player 操作".into());
                }
                step_requested = true;
            }
            "--max-events" => {
                max_events = required(args, &mut index, "--max-events")?
                    .parse()
                    .map_err(|_| "--max-events 必须是整数")?;
            }
            "--max-sim-time-ms" => {
                max_sim_time_ms = required(args, &mut index, "--max-sim-time-ms")?
                    .parse()
                    .map_err(|_| "--max-sim-time-ms 必须是整数")?;
            }
            option if option.starts_with("--role") => {
                return Err("Player CLI 身份固定为 Player；不接受 --role".into());
            }
            option => return Err(format!("未知参数：{option}")),
        }
        index += 1;
    }
    let db = db.ok_or("必须提供 --db <路径>")?;
    if narration_observation.is_some() {
        command = Command::Narrate {
            observation_id: narration_observation.ok_or("缺少 --narrate")?,
            cursor: narration_cursor.ok_or("叙述必须提供 --cursor")?,
            text: narration_text.ok_or("叙述必须提供 --text")?,
            source_event_refs: narration_sources,
            claims_player_agreement,
        };
    } else if response_barrier.is_some() {
        let choice = match response_choice.as_deref() {
            Some("allow") => BarrierChoice::Allow,
            Some("avoid") => BarrierChoice::Avoid,
            Some(_) => return Err("--choice 只能是 allow 或 avoid".into()),
            None => return Err("--respond 必须提供 --choice".into()),
        };
        command = Command::Respond {
            barrier_id: response_barrier.ok_or("缺少 --respond")?,
            choice,
        };
    } else if pause_requested {
        command = Command::Pause;
    } else if step_requested {
        command = Command::Step {
            max_events,
            max_sim_time_ms,
        };
    } else if response_choice.is_some()
        || narration_text.is_some()
        || !narration_sources.is_empty()
        || claims_player_agreement
        || max_events != 128
        || max_sim_time_ms != 3_600_000
    {
        return Err("参数没有对应的 Player 操作".into());
    } else if observation_cursor.is_some() {
        command = Command::Observations {
            cursor: observation_cursor,
        };
    }
    Ok(Some(ParsedArgs { db, command }))
}

fn required(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .filter(|value| !value.starts_with('-'))
        .cloned()
        .ok_or_else(|| format!("{flag} 缺少参数"))
}

fn print_help() -> CliResult<()> {
    io::stdout().write_all(
        "RealWorld WP2-C Player CLI\n\n用法：\n  player_cli --db <路径>\n  player_cli --db <路径> --observations [--cursor <游标>]\n  player_cli --db <路径> --narrate <观察ID> --cursor <游标> --text <文本> [--source-event-ref <事件ID>]... [--claims-player-agreement]\n  player_cli --db <路径> --respond <屏障ID> --choice <allow|avoid>\n  player_cli --db <路径> --pause\n  player_cli --db <路径> --step [--max-events <1..128>] [--max-sim-time-ms <1..3600000>]\n\n身份由可信宿主固定为 Player；不接受 --role。\n".as_bytes(),
    )?;
    Ok(())
}

fn write_json(value: &Value) -> CliResult<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    io::stdout().write_all(&bytes)?;
    Ok(())
}
