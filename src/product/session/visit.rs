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
    back_label: &str,
) -> Result<EditionChoice> {
    if !navigable {
        return ordinal(prompt, choices).map(EditionChoice::Select);
    }
    let controls = format!("b {back_label}，q 取消");
    let prompt = format!("{prompt}（{controls}）");
    select_edition_choice(choices, true, |repeated| {
        if repeated {
            println!("请输入 1 到 {choices} 之间的序号，或选 {controls}。");
        }
        read_answer(&prompt)
    })
}

#[derive(Debug, Eq, PartialEq)]
enum VisitPath {
    Selected(PathBuf),
    Back,
    Cancel,
}

fn select_path(
    mut read: impl FnMut(bool) -> Result<String>,
    mut accepts: impl FnMut(&Path) -> io::Result<bool>,
) -> Result<VisitPath> {
    let mut repeated = false;
    loop {
        let answer = read(repeated)?;
        match answer.as_str() {
            "b" => return Ok(VisitPath::Back),
            "q" => return Ok(VisitPath::Cancel),
            "" => {}
            _ => {
                let path = PathBuf::from(answer);
                if accepts(&path).map_err(|_| Error::new("STORAGE_ERROR"))? {
                    return Ok(VisitPath::Selected(path));
                }
            }
        }
        repeated = true;
    }
}

fn prompt_path(
    prompt: &str,
    navigable: bool,
    retry: &str,
    accepts: impl FnMut(&Path) -> io::Result<bool>,
) -> Result<VisitPath> {
    if !navigable {
        return ask(prompt).map(PathBuf::from).map(VisitPath::Selected);
    }
    let prompt = format!("{prompt}（b 返回首页，q 取消；同名路径请加 ./）");
    select_path(
        |repeated| {
            if repeated {
                println!("{retry}");
            }
            read_answer(&prompt)
        },
        accepts,
    )
}

fn entry_exists(path: &Path) -> io::Result<bool> {
    // Existing entries still go through the original reader, including
    // malformed files and links whose targets cannot be opened.
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

fn destination_available(path: &Path) -> io::Result<bool> {
    // This read-only hint must not create anything or replace the final
    // initializer check. Leave links to the existing initializer as well.
    match path.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => Ok(true),
        Ok(meta) if meta.is_dir() => Ok(path.read_dir()?.next().transpose()?.is_none()),
        Ok(_) => Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotADirectory => Ok(false),
        Err(error) => Err(error),
    }
}

// Both origin pickers can cancel before binding a role. Interpret a
// top-level Back as that same read-only cancellation plus a return home;
// a nested edition role Back is still handled inside the edition picker.
fn leave_origin_preview(choice: EditionChoice, exit: &mut VisitPath) -> EditionChoice {
    if choice == EditionChoice::Back {
        *exit = VisitPath::Back;
        return EditionChoice::Cancel;
    }
    choice
}

enum NewOrigin {
    ReviewedPath(PathBuf),
    IncludedFerry,
}

fn new_life(config: Option<&Path>, navigable: bool, included_ferry: bool) -> Result<VisitPath> {
    let source = if included_ferry {
        NewOrigin::IncludedFerry
    } else {
        match prompt_path(
            "选择世界与起点：输入经过审核的开局文件或创作输出目录（不是原稿）",
            navigable,
            "未找到开局。请改填开局文件或创作输出目录。",
            entry_exists,
        )? {
            VisitPath::Selected(path) => NewOrigin::ReviewedPath(path),
            exit => return Ok(exit),
        }
    };
    let output_prompt = "新存档目录（请用空目录，路径不用引号）";
    let destination = prompt_path(output_prompt, navigable, "请输入存档路径。", |_| {
        Ok(true)
    })?;
    let VisitPath::Selected(mut root) = destination else {
        return Ok(destination);
    };
    let mut exit = VisitPath::Cancel;
    let mut first_choice = |prompt: &str, count| {
        edition_choice(prompt, count, navigable, "返回首页")
            .map(|choice| leave_origin_preview(choice, &mut exit))
    };
    let single_role = |world: &str, entry: &str, choices: &[RoleOption<'_>]| {
        show_roles(world, entry, choices);
        first_choice("输入角色序号", choices.len())
    };
    let fixture = match source {
        NewOrigin::IncludedFerry => ProductWorldFixture::choose_included_ferry(single_role)?,
        NewOrigin::ReviewedPath(ref path) if path.symlink_metadata().is_ok_and(|m| m.is_dir()) => {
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
                    first_choice("输入起点序号", starts.len())
                },
                |world, entry, roles| {
                    show_roles(world, entry, roles);
                    edition_choice("输入角色序号", roles.len(), navigable, "返回起点")
                },
            )?
        }
        NewOrigin::ReviewedPath(path) => ProductWorldFixture::choose_entry(&path, single_role)?,
    };
    let Some(fixture) = fixture else {
        return Ok(exit);
    };
    // Keep the already validated fixture, even if the source changes while
    // correcting the destination. Never retry an actual initialization.
    if navigable && !destination_available(&root).map_err(|_| Error::new("STORAGE_ERROR"))? {
        let retry = "目录已被占用或不能用作存档。请选择新目录或空目录。";
        println!("{retry}");
        let corrected = prompt_path(output_prompt, true, retry, destination_available)?;
        let VisitPath::Selected(path) = corrected else {
            return Ok(corrected);
        };
        root = path;
    }
    init_fixture_with_config(&root, fixture, config)?;
    Ok(VisitPath::Selected(root))
}

fn check_save_entry(path: &Path) -> io::Result<bool> {
    entry_exists(&path.join(META_FILE))
}

fn select_life(config: Option<&Path>, navigable: bool) -> Result<Option<(PathBuf, bool)>> {
    loop {
        let options = if config.is_none() {
            "1 新生活　2 继续存档或分支　3 体验内置渡口（离线）"
        } else {
            "1 新生活　2 继续存档或分支"
        };
        let prompt = if navigable {
            format!("{options}（q 取消）")
        } else {
            options.into()
        };
        let choice = read_answer(&prompt)?;
        let returning = match choice.as_str() {
            "1" => false,
            "2" => true,
            "3" if config.is_none() => false,
            "q" if navigable => return Ok(None),
            _ if navigable => {
                println!("请输入菜单中的序号，或选 q 取消。");
                continue;
            }
            _ => return Err(Error::new("INVALID_SCHEMA")),
        };
        let choice = if returning {
            prompt_path(
                "已有存档或分支的目录",
                navigable,
                "未找到存档。请改填存档或分支目录，不要填创作输出目录。",
                check_save_entry,
            )?
        } else {
            new_life(config, navigable, choice == "3")?
        };
        match choice {
            VisitPath::Selected(root) => return Ok(Some((root, returning))),
            VisitPath::Back => continue,
            VisitPath::Cancel => return Ok(None),
        }
    }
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
    let navigable = config.is_none() && io::stdin().is_terminal() && io::stdout().is_terminal();
    let Some((root, returning)) = select_life(config, navigable)? else {
        println!("已取消，未创建存档。");
        return Ok(());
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
    fn path_controls_stop_before_lookup_and_literal_names_still_work() {
        for (answer, expected) in [("b", VisitPath::Back), ("q", VisitPath::Cancel)] {
            let mut inputs = [answer, "not consumed"].into_iter();
            let actual = select_path(
                |_| Ok(inputs.next().unwrap().to_owned()),
                |_| panic!("control read as a path"),
            )
            .unwrap();
            assert_eq!(actual, expected);
            assert_eq!(inputs.next(), Some("not consumed"));
        }
        for name in ["./b", "./q"] {
            let actual = select_path(
                |_| Ok(name.to_owned()),
                |path| {
                    assert_eq!(path, Path::new(name));
                    Ok(true)
                },
            )
            .unwrap();
            assert_eq!(actual, VisitPath::Selected(PathBuf::from(name)));
        }
    }

    #[test]
    fn destination_correction_keeps_the_validated_role_and_never_reserves_a_save() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "realworld-visit-retry-{}-{stamp}",
            std::process::id()
        ));
        let source = root.join("ferry.json");
        let fresh = root.join("fresh");
        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(!entry_exists(&source).unwrap());
        fs::write(
            &source,
            include_bytes!("../../../docs/examples/ferry-dawn.json"),
        )
        .unwrap();
        let cancel =
            ProductWorldFixture::choose_entry(&source, |_, _, _| Ok(EditionChoice::Cancel))
                .unwrap();
        assert!(cancel.is_none());
        let selected = ProductWorldFixture::choose_entry(&source, |_, _, choices| {
            assert_eq!(choices[1].name, "Noor");
            fs::write(&source, b"changed during selection").unwrap();
            Ok(EditionChoice::Select(1))
        })
        .unwrap()
        .unwrap();
        let mut inputs = [&root, &source, &fresh, &empty].into_iter();
        let path = select_path(
            |_| Ok(inputs.next().unwrap().to_string_lossy().into_owned()),
            destination_available,
        )
        .unwrap();
        assert_eq!(path, VisitPath::Selected(fresh.clone()));
        assert_eq!(inputs.next(), Some(&empty));
        assert!(destination_available(&empty).unwrap());
        assert!(!fresh.exists());
        assert_eq!(selected.player_role().unwrap()["name"], "Noor");
        // The path can become occupied after the hint: final initialization
        // still refuses it without consuming the other answer or overwriting.
        fs::write(&fresh, b"already here").unwrap();
        let error = init_fixture_with_config(&fresh, selected, None).unwrap_err();
        assert_eq!(error.code(), "OUTPUT_NOT_EMPTY");
        assert_eq!(fs::read(&fresh).unwrap(), b"already here");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn terminal_can_correct_a_missing_save_without_consuming_play_input() {
        let mut inputs = ["", "missing", "edition", "my save", "/look"].into_iter();
        let mut prompts = Vec::new();
        let save = select_path(
            |repeated| {
                prompts.push(repeated);
                Ok(inputs.next().unwrap().into())
            },
            |path| match path.to_str().unwrap() {
                "missing" | "edition" => Ok(false),
                "my save" => Ok(true),
                answer => panic!("unexpected path: {answer}"),
            },
        )
        .unwrap();
        assert_eq!(save, VisitPath::Selected(PathBuf::from("my save")));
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
        let selected = select_path(
            |repeated| {
                prompts.push(repeated);
                Ok(answers.next().unwrap().to_string_lossy().into_owned())
            },
            check_save_entry,
        )
        .unwrap();
        assert_eq!(prompts, [false, true, true]);
        assert_eq!(selected, VisitPath::Selected(malformed.clone()));
        let error = ProductSession::open(malformed, None).err().unwrap();
        assert_eq!(error.code(), "STORAGE_ERROR");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_selection_stops_on_unreadable_paths_or_eof() {
        let err = select_path(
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
        let err = select_path(|_| answers.next().unwrap(), |_| Ok(false)).unwrap_err();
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
    fn top_level_back_cancels_only_the_origin_preview() {
        for (answer, choice, visit) in [
            ("b", EditionChoice::Cancel, VisitPath::Back),
            ("q", EditionChoice::Cancel, VisitPath::Cancel),
            ("2", EditionChoice::Select(1), VisitPath::Cancel),
        ] {
            let mut inputs = [answer, "/look"].into_iter();
            let selected =
                select_edition_choice(2, true, |_| Ok(inputs.next().unwrap().to_owned())).unwrap();
            let mut exit = VisitPath::Cancel;
            assert_eq!(leave_origin_preview(selected, &mut exit), choice);
            assert_eq!(exit, visit);
            assert_eq!(inputs.next(), Some("/look"));
        }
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
