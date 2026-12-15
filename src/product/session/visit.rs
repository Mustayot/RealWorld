//! Player setup only. Review and acceptance stay with the author. Start
//! paused so the player can read the opening before the first clock tick.
use super::{
    META_FILE, ProductSession, ProductWorldFixture, init_fixture_with_config, normalize_input_line,
    pacing, presentation::inline,
};
use crate::product_world::{EditionChoice, RoleOption};
use crate::{Error, Result};
use std::io::{self, ErrorKind, IsTerminal, Write};
use std::path::{Path, PathBuf};

fn read_answer(prompt: &str) -> Result<String> {
    let storage = |_: io::Error| Error::new("STORAGE_ERROR");
    let mut line = String::new();
    print!("{prompt} > ");
    io::stdout().flush().map_err(storage)?;
    if io::stdin().read_line(&mut line).map_err(storage)? == 0 {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(normalize_input_line(&line).to_owned())
}

fn ask(prompt: &str) -> Result<String> {
    let answer = read_answer(prompt)?;
    if answer.is_empty() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(answer)
}

fn parse_ordinal(answer: &str, choices: usize) -> Option<usize> {
    answer
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .filter(|index| *index < choices)
}

fn select_ordinal(
    choices: usize,
    interactive: bool,
    mut read: impl FnMut(bool) -> Result<String>,
) -> Result<usize> {
    let mut repeated = false;
    loop {
        let answer = read(repeated)?;
        if let Some(index) = parse_ordinal(&answer, choices) {
            return Ok(index);
        }
        if !interactive {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        repeated = true;
    }
}

fn ordinal(prompt: &str, choices: usize) -> Result<usize> {
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    select_ordinal(choices, interactive, |repeated| {
        if repeated {
            println!("请输入 1 到 {choices} 之间的序号。");
        }
        // EOF and I/O errors propagate instead of refreshing the menu.
        read_answer(prompt)
    })
}

fn role_label(name: &str, occupation: &str) -> String {
    format!("{}（{}）", inline(name), inline(occupation))
}

fn show_roles(world: &str, entry: &str, choices: &[RoleOption<'_>]) {
    println!("{world} · {entry}　你想成为谁？");
    let labels: Vec<_> = choices
        .iter()
        .map(|role| role_label(role.name, role.role))
        .collect();
    for (i, (label, role)) in labels.iter().zip(choices).enumerate() {
        if labels.iter().filter(|s| *s == label).count() > 1 {
            println!("  {}. {label} [{}]", i + 1, role.id);
        } else {
            println!("  {}. {label}", i + 1);
        }
    }
}

fn choose_role(world: &str, entry: &str, choices: &[RoleOption<'_>]) -> Result<usize> {
    show_roles(world, entry, choices);
    ordinal("输入角色序号", choices.len())
}

fn select_edition_choice(
    choices: usize,
    allow_back: bool,
    mut read: impl FnMut(bool) -> Result<String>,
) -> Result<EditionChoice> {
    let mut repeated = false;
    loop {
        let answer = read(repeated)?;
        match answer.as_str() {
            "b" if allow_back => return Ok(EditionChoice::Back),
            "q" => return Ok(EditionChoice::Cancel),
            _ => {
                if let Some(index) = parse_ordinal(&answer, choices) {
                    return Ok(EditionChoice::Select(index));
                }
            }
        }
        repeated = true;
    }
}

fn edition_choice(
    prompt: &str,
    choices: usize,
    navigable: bool,
    allow_back: bool,
) -> Result<EditionChoice> {
    if !navigable {
        return ordinal(prompt, choices).map(EditionChoice::Select);
    }
    let controls = if allow_back {
        "b 返回起点，q 取消"
    } else {
        "q 取消"
    };
    let prompt = format!("{prompt}（{controls}）");
    select_edition_choice(choices, allow_back, |repeated| {
        if repeated {
            println!("请输入 1 到 {choices} 之间的序号，或选 {controls}。");
        }
        read_answer(&prompt)
    })
}

fn new_life(config: Option<&Path>) -> Result<Option<PathBuf>> {
    let file = ask("选择世界与起点：输入经过审核的开局文件或创作输出目录（不是原稿）")?;
    let root = PathBuf::from(ask("新存档目录（请用空目录，路径不用引号）")?);
    let path = Path::new(&file);
    let fixture = if path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
    {
        let navigable = config.is_none() && io::stdin().is_terminal() && io::stdout().is_terminal();
        ProductWorldFixture::choose_edition(
            path,
            navigable,
            |starts| {
                println!("选择开局（这里是作者设定的起始时间）：");
                for (ordinal, start) in starts.iter().enumerate() {
                    let choices = start
                        .offered_roles
                        .iter()
                        .map(|(name, occupation)| role_label(name, occupation))
                        .collect::<Vec<_>>();
                    let preview = if choices.is_empty() {
                        String::new()
                    } else {
                        format!(" · 可选角色：{}", choices.join("、"))
                    };
                    println!("  {}. 开局 {} 毫秒{preview}", ordinal + 1, start.origin_ms);
                }
                edition_choice("输入起点序号", starts.len(), navigable, false)
            },
            |world, entry, roles| {
                show_roles(world, entry, roles);
                edition_choice("输入角色序号", roles.len(), navigable, true)
            },
        )?
    } else {
        Some(ProductWorldFixture::choose_entry(path, choose_role)?)
    };
    let Some(fixture) = fixture else {
        return Ok(None);
    };
    init_fixture_with_config(&root, fixture, config)?;
    Ok(Some(root))
}

fn select_saved_path(
    mut read: impl FnMut(bool) -> Result<String>,
    mut check_save_entry: impl FnMut(&Path) -> io::Result<()>,
) -> Result<PathBuf> {
    let mut repeated = false;
    loop {
        let path = PathBuf::from(read(repeated)?);
        if !path.as_os_str().is_empty() {
            match check_save_entry(&path) {
                Ok(()) => return Ok(path),
                Err(error) => match error.kind() {
                    ErrorKind::NotFound | ErrorKind::NotADirectory => {}
                    _ => return Err(Error::new("STORAGE_ERROR")),
                },
            }
        }
        repeated = true;
    }
}

fn check_save_entry(path: &Path) -> io::Result<()> {
    // An existing entry belongs to the original opener, even when it
    // is not a regular file or a link target cannot be read.
    path.join(META_FILE).symlink_metadata().map(|_| ())
}

fn saved_life(config: Option<&Path>) -> Result<PathBuf> {
    let prompt = "已有存档或分支的目录";
    if config.is_some() || !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return ask(prompt).map(PathBuf::from);
    }
    select_saved_path(
        |repeated| {
            if repeated {
                println!("未找到存档。请改填存档或分支目录，不要填创作输出目录。");
            }
            read_answer(prompt)
        },
        check_save_entry,
    )
}

fn options(args: &[String]) -> Result<(bool, Option<&Path>)> {
    let mut pairs = args.chunks_exact(2);
    if !pairs.remainder().is_empty() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let mut terminal = false;
    let mut config = None;
    for pair in &mut pairs {
        let value = pair[1].as_str();
        match pair[0].as_str() {
            "--terminal" if value == "xterm" && !terminal => terminal = true,
            "--config" if !value.is_empty() && !value.starts_with("--") && config.is_none() => {
                config = Some(Path::new(value));
            }
            _ => return Err(Error::new("INVALID_SCHEMA")),
        }
    }
    Ok((terminal, config))
}

pub(super) fn run(args: &[String]) -> Result<()> {
    let (terminal, config) = options(args)?;
    if config.is_some() && !cfg!(feature = "live-model") {
        return Err(Error::new("LIVE_MODEL_UNAVAILABLE"));
    }
    if terminal && !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return Err(Error::new("UNSUPPORTED"));
    }
    let (root, returning) = match ask("1 新生活　2 继续存档或分支")?.as_str() {
        "1" => match new_life(config)? {
            Some(root) => (root, false),
            None => {
                println!("已取消，未创建存档。");
                return Ok(());
            }
        },
        "2" => (saved_life(config)?, true),
        _ => return Err(Error::new("INVALID_SCHEMA")),
    };
    let mut session = ProductSession::open(root, config)?;
    if config.is_none() {
        println!("离线试玩：没有接入模型，不能理解陌生行动或即兴对话。");
    }
    if !session.cursor.paused {
        session.pause()?;
    }
    let next = if returning { "继续" } else { "开始" };
    println!("先用 /look 看看周围。/resume {next}，/pause 暂停，/quit 保存退出。");
    println!("运行时用 /fork 新目录 另存分支，你仍在原存档。下次选 2 打开分支。");
    if returning {
        pacing::return_visit(session, terminal)
    } else {
        pacing::play(session, terminal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn terminal_can_correct_a_missing_save_without_consuming_play_input() {
        let mut inputs = ["", "missing", "edition", "my save", "/look"].into_iter();
        let mut prompts = Vec::new();
        let save = select_saved_path(
            |repeated| {
                prompts.push(repeated);
                Ok(inputs.next().unwrap().into())
            },
            |path| match path.to_str().unwrap() {
                "missing" | "edition" => Err(ErrorKind::NotFound.into()),
                "my save" => Ok(()),
                answer => panic!("unexpected path: {answer}"),
            },
        )
        .unwrap();
        assert_eq!(save, PathBuf::from("my save"));
        assert_eq!(prompts, [false, true, true, true]);
        assert_eq!(inputs.next(), Some("/look"));
    }

    #[test]
    fn a_malformed_existing_save_entry_reaches_the_opener_once() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "realworld-visit-entry-{}-{stamp}",
            std::process::id()
        ));
        let edition = root.join("edition");
        let source = root.join("origin.json");
        let malformed = root.join("malformed");
        fs::create_dir_all(&edition).unwrap();
        fs::write(&source, b"{}").unwrap();
        fs::create_dir_all(malformed.join(META_FILE)).unwrap();

        let mut answers = [source, edition, malformed.clone()].into_iter();
        let mut prompts = Vec::new();
        let selected = select_saved_path(
            |repeated| {
                prompts.push(repeated);
                Ok(answers.next().unwrap().to_string_lossy().into_owned())
            },
            check_save_entry,
        )
        .unwrap();
        assert_eq!(prompts, [false, true, true]);
        assert_eq!(selected, malformed);
        let error = ProductSession::open(selected, None).err().unwrap();
        assert_eq!(error.code(), "STORAGE_ERROR");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_selection_stops_on_unreadable_paths_or_eof() {
        let err = select_saved_path(
            |repeated| {
                assert!(!repeated);
                Ok("unreadable".into())
            },
            |_| Err(io::ErrorKind::PermissionDenied.into()),
        )
        .unwrap_err();
        assert_eq!(err.code(), "STORAGE_ERROR");

        let eof = Err(Error::new("INVALID_SCHEMA"));
        let mut answers = [Ok("missing".into()), eof].into_iter();
        let err = select_saved_path(
            |_| answers.next().unwrap(),
            |_| Err(io::ErrorKind::NotFound.into()),
        )
        .unwrap_err();
        assert_eq!(err.code(), "INVALID_SCHEMA");
    }

    #[test]
    fn edition_role_picker_can_back_out_without_consuming_the_start_choice() {
        let mut inputs = ["3", "b", "2"].into_iter();
        let choice = select_edition_choice(2, true, |repeated| {
            let value = inputs.next().unwrap();
            assert_eq!(repeated, value == "b");
            Ok(value.to_owned())
        })
        .unwrap();
        assert_eq!(choice, EditionChoice::Back);
        assert_eq!(inputs.next(), Some("2"));
    }

    #[test]
    fn edition_picker_cancels_and_stops_on_eof_instead_of_selecting() {
        for allow_back in [false, true] {
            assert_eq!(
                select_edition_choice(2, allow_back, |repeated| {
                    assert!(!repeated);
                    Ok("q".to_owned())
                })
                .unwrap(),
                EditionChoice::Cancel
            );
        }
        let mut inputs = [Ok("b".to_owned()), Err(Error::new("INVALID_SCHEMA"))].into_iter();
        assert_eq!(
            select_edition_choice(2, false, |_| inputs.next().unwrap())
                .unwrap_err()
                .code(),
            "INVALID_SCHEMA"
        );
    }

    #[test]
    fn terminal_can_retry_invalid_choices_without_consuming_the_next_menu() {
        let mut inputs = ["0", "3", "nonnumeric", "", "2", "/look"].into_iter();
        let mut prompts = Vec::new();
        let selection = select_ordinal(2, true, |repeated| {
            prompts.push(repeated);
            Ok(inputs.next().unwrap().into())
        })
        .unwrap();
        assert_eq!(selection, 1);
        assert_eq!(prompts, [false, true, true, true, true]);
        assert_eq!(inputs.next(), Some("/look"));
    }

    #[test]
    fn scripts_reject_an_invalid_ordinal_after_one_read() {
        for text in ["0", "3", "2 1", "", "999999999999999999999999999999"] {
            let err = select_ordinal(2, false, |repeated| {
                assert!(!repeated);
                Ok(text.into())
            })
            .unwrap_err();
            assert_eq!(err.code(), "INVALID_SCHEMA", "{text}");
        }
    }

    #[test]
    fn retry_stops_on_read_error_instead_of_guessing_a_choice() {
        for code in ["INVALID_SCHEMA", "STORAGE_ERROR"] {
            let mut reads = 0;
            let err = select_ordinal(2, true, |repeated| {
                reads += 1;
                if repeated {
                    Err(Error::new(code))
                } else {
                    Ok("3".into())
                }
            })
            .unwrap_err();
            assert_eq!(err.code(), code);
            assert_eq!(reads, 2);
        }
    }
}
