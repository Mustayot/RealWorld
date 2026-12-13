//! Player setup only. Review and acceptance stay with the author. Start
//! paused so the player can read the opening before the first clock tick.
use super::{
    ProductSession, ProductWorldFixture, init_fixture, normalize_input_line, pacing,
    presentation::inline,
};
use crate::{Error, Result};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

fn ask(prompt: &str) -> Result<String> {
    let storage = |_: io::Error| Error::new("STORAGE_ERROR");
    let mut line = String::new();
    print!("{prompt} > ");
    io::stdout().flush().map_err(storage)?;
    io::stdin().read_line(&mut line).map_err(storage)?;
    let answer = normalize_input_line(&line);
    if answer.is_empty() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(answer.to_owned())
}

fn new_life() -> Result<PathBuf> {
    let file = ask("选择世界与起点：输入已审核的角色开局文件路径（不是原稿）")?;
    let root = PathBuf::from(ask("新存档目录（请用空目录，路径不用引号）")?);
    let fixture = ProductWorldFixture::choose_entry(Path::new(&file), |world, entry, choices| {
        println!("{world} · {entry}　你想成为谁？");
        let labels: Vec<_> = choices
            .iter()
            .map(|role| format!("{}（{}）", inline(role.name), inline(role.role)))
            .collect();
        for (i, (label, role)) in labels.iter().zip(choices).enumerate() {
            if labels.iter().filter(|s| *s == label).count() > 1 {
                println!("  {}. {label} [{}]", i + 1, role.id);
            } else {
                println!("  {}. {label}", i + 1);
            }
        }
        ask("输入角色序号")?
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))
    })?;
    init_fixture(&root, fixture)?;
    Ok(root)
}

pub(super) fn run(options: &[String]) -> Result<()> {
    let terminal = match options {
        [] => false,
        [flag, mode] if flag == "--terminal" && mode == "xterm" => true,
        _ => return Err(Error::new("INVALID_SCHEMA")),
    };
    if terminal && !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return Err(Error::new("UNSUPPORTED"));
    }
    println!("离线试玩：没有接入模型，不能理解陌生行动或即兴对话。");
    let root = match ask("1 新生活　2 继续存档或分支")?.as_str() {
        "1" => new_life()?,
        "2" => PathBuf::from(ask("已有存档或分支的目录")?),
        _ => return Err(Error::new("INVALID_SCHEMA")),
    };
    let mut session = ProductSession::open(root, None)?;
    if !session.cursor.paused {
        session.pause()?;
    }
    println!("先用 /look 看看周围。/resume 开始，/pause 暂停，/quit 保存退出。");
    println!("运行时用 /fork 新目录 另存分支，你仍在原存档。下次选 2 打开分支。");
    pacing::play(session, terminal)
}
