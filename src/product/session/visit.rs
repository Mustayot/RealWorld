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

fn ordinal(prompt: &str) -> Result<usize> {
    ask(prompt)?
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .ok_or_else(|| Error::new("INVALID_SCHEMA"))
}

fn choose_role(
    world: &str,
    entry: &str,
    choices: &[crate::product_world::RoleOption<'_>],
) -> Result<usize> {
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
    ordinal("输入角色序号")
}

fn new_life() -> Result<PathBuf> {
    let file = ask("选择世界与起点：输入经过审核的开局文件或创作输出目录（不是原稿）")?;
    let root = PathBuf::from(ask("新存档目录（请用空目录，路径不用引号）")?);
    let path = Path::new(&file);
    let fixture = if path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
    {
        ProductWorldFixture::choose_edition(
            path,
            |starts| {
                println!("选择开局（这里是作者设定的起始时间）：");
                for (ordinal, authored_time) in starts.iter().enumerate() {
                    println!("  {}. 开局 {authored_time} 毫秒", ordinal + 1);
                }
                ordinal("输入起点序号")
            },
            choose_role,
        )?
    } else {
        ProductWorldFixture::choose_entry(path, choose_role)?
    };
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
