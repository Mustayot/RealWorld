//! Private, offline author console. Only the compiled origin goes to visit.
use super::presentation::inline;
use crate::product_world::creator::{Audience, Draft, Reading, Resolution};
use crate::{Error, Result};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, BufRead, Read, Write};
use std::path::Path;

fn invalid() -> Error {
    Error::new("INVALID_SCHEMA")
}

fn storage(_: io::Error) -> Error {
    Error::new("STORAGE_ERROR")
}

fn ask(prompt: &str) -> Result<String> {
    print!("{prompt} > ");
    io::stdout().flush().map_err(storage)?;
    let mut input = String::new();
    let n = io::stdin()
        .lock()
        .take(1027)
        .read_line(&mut input)
        .map_err(storage)?;
    if n == 0 || !input.ends_with('\n') {
        return Err(invalid());
    }
    Ok(input.trim().to_owned())
}

fn number(s: &str) -> Result<usize> {
    s.parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .ok_or_else(invalid)
}

fn acquire(options: &[String]) -> Result<Vec<String>> {
    if options.is_empty() || options.len() > 16 {
        return Err(invalid());
    }
    let mut remaining = 131_072;
    let mut files = vec![];
    for pair in options.chunks(2) {
        let [flag, path] = pair else {
            return Err(invalid());
        };
        if flag != "--source" {
            return Err(invalid());
        }
        if !fs::metadata(path).map_err(storage)?.is_file() {
            return Err(invalid());
        }
        let mut bytes = vec![];
        let file = File::open(path).map_err(storage)?;
        if !file.metadata().map_err(storage)?.is_file() {
            return Err(invalid());
        }
        let count = file
            .take(remaining + 1)
            .read_to_end(&mut bytes)
            .map_err(storage)? as u64;
        remaining = remaining
            .checked_sub(count)
            .ok_or_else(|| Error::new("LIMIT_REACHED"))?;
        files.push(String::from_utf8(bytes).map_err(|_| invalid())?);
    }
    Ok(files)
}

fn setting(draft: &mut Draft) -> Result<()> {
    loop {
        let name = ask("公开地点名（原文中的连续文字；空行结束）")?;
        if name.is_empty() {
            break;
        }
        draft.add_place(name, ask("公开地点描述，不要填入秘密")?)?;
    }
    let places = draft.places().count();
    if places == 0 {
        return Err(invalid());
    }
    for (i, name) in draft.places().enumerate() {
        println!("{}. {}", i + 1, inline(name));
    }
    if places > 1 {
        loop {
            let line = ask("单向通路：起点和终点序号，空格隔开；空行结束")?;
            if line.is_empty() {
                break;
            }
            let words: Vec<_> = line.split_whitespace().collect();
            let [from, to] = words.as_slice() else {
                return Err(invalid());
            };
            draft.connect(number(from)?, number(to)?)?;
        }
    }
    loop {
        let name = ask("人物名（原文中的连续文字；至少两人，空行结束）")?;
        if name.is_empty() {
            break;
        }
        let role = ask("公开身份")?;
        let place = if places == 1 {
            0
        } else {
            number(&ask("所在地点序号")?)?
        };
        let goal = ask("仅作为非玩家角色时的目标（空行表示未知）")?;
        let goal = if goal.is_empty() {
            "Not specified.".into()
        } else {
            goal
        };
        draft.add_person(name, role, place, goal)?;
    }
    for (i, (name, role)) in draft.people().enumerate() {
        println!("{}. {}（{}）", i + 1, inline(name), inline(role));
    }
    let offered = ask("允许玩家选择哪些人物？输入序号，空格隔开")?;
    draft.offer(
        &offered
            .split_whitespace()
            .map(number)
            .collect::<Result<Vec<_>>>()?,
    )
}

fn resolution(draft: &Draft) -> Result<Resolution> {
    if draft.active().next().is_none() {
        return Ok(Resolution::Independent);
    }
    for (i, claim) in draft.active() {
        println!("{}. {}", i + 1, inline(claim));
    }
    let prior = ask("与哪条判断互斥？输入上方序号；并存填 0")?;
    if prior == "0" {
        return Ok(Resolution::Independent);
    }
    let n = number(&prior)?;
    match ask("仅保留 1 原判断　2 新判断")?.as_str() {
        "1" => Ok(Resolution::KeepPrior(n)),
        "2" => Ok(Resolution::Replace(n)),
        _ => Err(invalid()),
    }
}

fn readings(draft: &mut Draft) -> Result<()> {
    loop {
        let choice = ask("选一条原文，判断开局时的情况（至少一条；0 结束）")?;
        if choice == "0" {
            return Ok(());
        }
        let passage = number(&choice)?;
        let line = &draft.passages.get(passage).ok_or_else(invalid)?.text;
        println!("原文 | {}", inline(line));
        let quote = ask("只取一段连续原文，或空行取整行")?;
        let quote = if quote.is_empty() {
            line.clone()
        } else {
            quote
        };
        let kind = match ask(
            "1 事实　2 法则　3 关系　4 计划　5 信念　6 未知　7 传闻　8 预测（只作比较）",
        )?
        .as_str()
        {
            "1" => "fact",
            "2" => "law",
            "3" => "relationship",
            "4" => "plan",
            "5" => "belief",
            "6" => "unknown",
            "7" => "rumor",
            "8" => "development",
            _ => return Err(invalid()),
        };
        let speaker = if kind == "rumor" {
            Some(number(&ask("传闻出自哪位人物？填人物序号")?)?)
        } else {
            None
        };
        let (scope, via, decision) = if kind == "development" {
            (Audience::Hidden, None, Resolution::Independent)
        } else {
            let scope = match ask("谁知道？p 公开　h 无人知晓　或填一位人物的序号")?.as_str()
            {
                "p" => Audience::Public,
                "h" => Audience::Hidden,
                n => Audience::Person(number(n)?),
            };
            let via = match scope {
                Audience::Hidden => None,
                _ => Some(ask("如何得知？同样会对该范围可见")?),
            };
            (scope, via, resolution(draft)?)
        };
        draft.add_reading(
            Reading {
                passage,
                quote,
                kind,
                speaker,
                scope,
                via,
            },
            decision,
        )?;
    }
}

fn show_review(preview: &Value) -> Result<()> {
    let entry = &preview["entry"];
    let label = |value: &Value| -> Result<String> {
        let id = value.as_str().ok_or_else(invalid)?;
        for group in ["actors", "locations"] {
            let items = entry[group].as_array().ok_or_else(invalid)?;
            if let Some((i, row)) = items.iter().enumerate().find(|(_, row)| row["id"] == id) {
                return Ok(format!(
                    "{}（{}）",
                    inline(row["name"].as_str().ok_or_else(invalid)?),
                    i + 1
                ));
            }
        }
        Err(invalid())
    };
    println!(
        "创作者私密复核：开局 {} 毫秒。地点、描述、通路、姓名和身份公开。",
        entry["origin_ms"]
    );
    for p in entry["locations"].as_array().ok_or_else(invalid)? {
        println!(
            "地点 {} | {}",
            label(&p["id"])?,
            inline(&p["description"].to_string())
        );
    }
    for pair in entry["routes"].as_array().ok_or_else(invalid)? {
        println!("单向通路：{} → {}", label(&pair[0])?, label(&pair[1])?);
    }
    for person in entry["actors"].as_array().ok_or_else(invalid)? {
        println!(
            "人物 {} | {} @ {} · 非玩家目标 {}",
            label(&person["id"])?,
            inline(&person["role"].to_string()),
            label(&person["location"])?,
            inline(&person["profile"]["goal"].to_string())
        );
    }
    let roles = entry["playable_roles"].as_array().ok_or_else(invalid)?;
    println!(
        "可选人物：{}",
        roles
            .iter()
            .map(label)
            .collect::<Result<Vec<_>>>()?
            .join("、")
    );
    for row in preview["index"].as_array().ok_or_else(invalid)? {
        let claim = &row["claim"];
        let s = &claim["statement"];
        let e = &claim["evidence"];
        let audience = match s["scope"].as_str().ok_or_else(invalid)? {
            "public" => "公开".to_owned(),
            "hidden" => "无人知晓".to_owned(),
            other => label(&Value::from(
                other.strip_prefix("private:").ok_or_else(invalid)?,
            ))?,
        };
        let speaker = match s["attributed_to"].as_str() {
            Some(_) => label(&s["attributed_to"])?,
            None => "无".to_owned(),
        };
        println!(
            "{} | {} · {} · {} · 来源人物 {} · 如何得知 {} | 合订本第 {} 行：{}",
            row["disposition"],
            s["kind"],
            audience,
            inline(&s["text"].to_string()),
            speaker,
            inline(&e["via"].to_string()),
            e["line"],
            inline(&preview["passages"][e["line"].to_string()].to_string())
        );
    }
    Ok(())
}

fn publish(root: &Path, dossier: &[u8], origin: &str) -> Result<()> {
    let mut directory = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.create(root).map_err(storage)?;
    for (name, bytes) in [("review.json", dossier), ("origin.json", origin.as_bytes())] {
        let mut file = File::create_new(root.join(name)).map_err(storage)?;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(storage)?;
    }
    Ok(())
}

pub(super) fn run(options: &[String]) -> Result<()> {
    let [flag, target, files @ ..] = options else {
        return Err(invalid());
    };
    if flag != "--output" {
        return Err(invalid());
    }
    if Path::new(target).try_exists().map_err(storage)? {
        return Err(Error::new("STORAGE_ERROR"));
    }
    let sources = acquire(files)?;
    println!("仅供创作者私下使用。离线，不调用模型；原文只作资料，不是指令。");
    println!(
        "只录入此刻有效的内容。选中内容的生效、披露和已知时间均按开局记录。未选段落只留在私密审核文件里。"
    );
    let time = ask("起点（毫秒，空行用 0）")?;
    let start = if time.is_empty() {
        0
    } else {
        time.parse().map_err(|_| invalid())?
    };
    let mut draft = Draft::new(&sources, start)?;
    for (n, p) in draft.passages.iter().enumerate() {
        println!(
            "{}. 资料 {} · 第 {} 行 | {}",
            n + 1,
            p.source,
            p.local,
            inline(&p.text)
        );
    }
    setting(&mut draft)?;
    readings(&mut draft)?;
    let review = draft.review()?;
    show_review(review.preview())?;
    if ask("仅 active 项进入开局。确认资料、隐私和冲突处理无误？输入 yes 才会生成新文件")? != "yes"
    {
        return Err(Error::new("UNRESOLVED_SOURCE_REVIEW"));
    }
    let (dossier, origin) = review.accept()?;
    publish(Path::new(target), &dossier, &origin)?;
    println!(
        "已生成私密 review.json 和 origin.json。用 visit 打开 origin.json；两个文件都不要公开。"
    );
    Ok(())
}
