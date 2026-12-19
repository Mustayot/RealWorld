//! Private, offline author console. Only the compiled origin goes to visit.
use super::{normalize_input_line, presentation::inline};
use crate::product_world::creator::{
    Audience, Dates, Draft, Edition, InitialHolding, Reading, Resolution, ReviewChoice, StartSetup,
};
use crate::product_world::edition::{MANIFEST_NAME, encode_origin_count};
use crate::{Error, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufRead, IsTerminal, Read, Write};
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

fn select_offered_roles(
    count: usize,
    interactive: bool,
    mut read: impl FnMut(bool) -> Result<String>,
) -> Result<Vec<usize>> {
    if interactive && count == 0 {
        return Err(invalid());
    }
    let mut repeated = false;
    loop {
        let answer = read(repeated)?;
        let numbers = answer
            .split_whitespace()
            .map(number)
            .collect::<Result<Vec<_>>>();
        if !interactive {
            return numbers;
        }
        if let Ok(roles) = numbers
            && !roles.is_empty()
            && roles.iter().all(|&index| index < count)
            && roles.iter().collect::<BTreeSet<_>>().len() == roles.len()
        {
            return Ok(roles);
        }
        // As with passage selection, retry only explicit decimal selections.
        // EOF, a blank answer or another kind of input is not a role choice.
        if answer.is_empty()
            || !answer
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_whitespace())
        {
            return Err(invalid());
        }
        repeated = true;
    }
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
    let count = draft.people().count();
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let offered = select_offered_roles(count, interactive, |repeated| {
        if repeated {
            println!("请选择不重复的人物序号（1 到 {count}），用空格隔开。");
        }
        ask("允许玩家选择哪些人物？输入序号，空格隔开")
    })?;
    draft.offer(&offered)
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

fn time(s: &str) -> Result<u64> {
    s.parse().map_err(|_| invalid())
}

fn dates(known: bool) -> Result<Dates> {
    let effective_ms = time(&ask("从何时起成立（含，毫秒）")?)?;
    let end = ask("何时起不再成立（不含，毫秒；空行表示无截止）")?;
    let until_ms = (!end.is_empty()).then(|| time(&end)).transpose()?;
    let revealed_ms = time(&ask("原作何时披露（毫秒；不决定人物是否知道）")?)?;
    let learned_ms = if known {
        Some(time(&ask("上述知情者何时得知（毫秒；须在成立期间）")?)?)
    } else {
        None
    };
    Ok(Dates {
        effective_ms,
        until_ms,
        revealed_ms,
        learned_ms,
    })
}

fn select_passage(
    count: usize,
    interactive: bool,
    mut read: impl FnMut(bool) -> Result<String>,
) -> Result<Option<usize>> {
    let mut repeated = false;
    loop {
        let choice = read(repeated)?;
        if choice == "0" {
            return Ok(None);
        }
        if let Ok(index) = number(&choice)
            && index < count
        {
            return Ok(Some(index));
        }
        if !interactive || choice.is_empty() || !choice.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid());
        }
        repeated = true;
    }
}

fn readings(draft: &mut Draft, timeline: bool) -> Result<()> {
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    loop {
        let count = draft.passages.len();
        let Some(passage) = select_passage(count, interactive, |repeated| {
            if repeated {
                println!("未找到这条原文。请输入 1 到 {count} 的序号，或输入 0 结束。");
            }
            ask("选一条原文，判断开局时的情况（至少一条；0 结束）")
        })?
        else {
            return Ok(());
        };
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
        let (scope, via, dates, decision) = if kind == "development" {
            (Audience::Hidden, None, None, Resolution::Independent)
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
            let dates = timeline.then(|| dates(via.is_some())).transpose()?;
            (scope, via, dates, resolution(draft)?)
        };
        draft.add_reading(
            Reading {
                passage,
                quote,
                kind,
                speaker,
                scope,
                via,
                dates,
            },
            decision,
        )?;
    }
}

// Use the compiler's entry scope, not the source disclosure or authored scope.
fn usable_custody_fact(row: &Value, owner: &str) -> bool {
    let statement = &row["claim"]["statement"];
    statement["kind"] == "fact"
        && row["disposition"] == "active"
        && row["entry_scope"]
            .as_str()
            .is_some_and(|scope| scope == "public" || scope.strip_prefix("private:") == Some(owner))
}

fn edit_inventory(preview: &Value) -> Result<Option<Vec<InitialHolding>>> {
    let actors = preview["entry"]["actors"].as_array().ok_or_else(invalid)?;
    let rows = preview["index"].as_array().ok_or_else(invalid)?;
    let mut holdings: Vec<InitialHolding> = Vec::new();
    println!("替换此起点的整份物品清单。每件物品要有一条独立、能证明持有的事实。");
    for (i, actor) in actors.iter().enumerate() {
        println!(
            "{}. {}",
            i + 1,
            inline(actor["name"].as_str().ok_or_else(invalid)?)
        );
    }
    loop {
        let choice = ask("持有人序号（空行确定新清单，「返回」保留旧清单）")?;
        match choice.as_str() {
            "" => return Ok(Some(holdings)),
            "返回" => return Ok(None),
            _ => {}
        }
        let owner = number(&choice)?;
        let id = actors
            .get(owner)
            .and_then(|actor| actor["id"].as_str())
            .ok_or_else(invalid)?;
        let available = |i, row: &Value| {
            usable_custody_fact(row, id) && !holdings.iter().any(|holding| holding.basis == i)
        };
        let mut found = false;
        for (i, row) in rows
            .iter()
            .enumerate()
            .filter(|(i, row)| available(*i, row))
        {
            let quote = row["claim"]["statement"]["text"]
                .as_str()
                .ok_or_else(invalid)?;
            println!("依据 {} | {}", i + 1, inline(quote));
            found = true;
        }
        if !found {
            println!("这位人物在此起点没有可用的知情事实。");
            continue;
        }
        let basis = number(&ask("选择明确说明这位人物持有此物的依据序号")?)?;
        let row = rows
            .get(basis)
            .filter(|row| available(basis, row))
            .ok_or_else(invalid)?;
        let quote = row["claim"]["statement"]["text"]
            .as_str()
            .ok_or_else(invalid)?;
        let name = ask("物品名（上述依据中的连续原文）")?;
        if name.is_empty() || !quote.contains(&name) {
            return Err(invalid());
        }
        holdings.push(InitialHolding {
            owner,
            basis,
            label: name,
        });
    }
}

fn edit_start_setup(preview: &Value) -> Result<Option<StartSetup>> {
    let entry = &preview["entry"];
    let actors = entry["actors"].as_array().ok_or_else(invalid)?;
    let places = entry["locations"].as_array().ok_or_else(invalid)?;
    let offered_roles = loop {
        let response = ask("此起点的可选人物序号（空格隔开；空行保留；「返回」放弃修改）")?;
        match response.as_str() {
            "" => break None,
            "返回" => return Ok(None),
            _ => {
                let indices = response
                    .split_whitespace()
                    .map(number)
                    .collect::<Result<Vec<_>>>();
                if let Ok(indices) = indices {
                    let unique = indices.iter().copied().collect::<BTreeSet<_>>();
                    if unique.len() == indices.len() && indices.iter().all(|&n| n < actors.len()) {
                        break Some(indices);
                    }
                }
                println!("请使用上方人物序号，不要重复。");
            }
        }
    };
    let mut placements = BTreeMap::new();
    loop {
        let response = ask(
            "改放已有角色（包括非玩家角色）：人物序号 地点序号（空行完成；「返回」放弃修改，不是角色移动）",
        )?;
        match response.as_str() {
            "" if offered_roles.is_none() && placements.is_empty() => return Ok(None),
            "" => {
                return Ok(Some(StartSetup {
                    offered_roles,
                    placements: placements.into_iter().collect(),
                }));
            }
            "返回" => return Ok(None),
            _ => {}
        }
        let mut words = response.split_whitespace();
        if let (Some(actor), Some(place), None) = (words.next(), words.next(), words.next())
            && let (Ok(actor), Ok(place)) = (number(actor), number(place))
            && actor < actors.len()
            && place < places.len()
            && let std::collections::btree_map::Entry::Vacant(entry) = placements.entry(actor)
        {
            entry.insert(place);
        } else {
            println!("请选择上方已有角色和地点；每人只改放一次。");
        }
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
    let rows = preview["index"].as_array().ok_or_else(invalid)?;
    for holding in entry["units"].as_array().ok_or_else(invalid)? {
        let owner = holding["owner"].as_str().ok_or_else(invalid)?;
        let (i, row) = rows
            .iter()
            .enumerate()
            .find(|(_, row)| row["claim"]["statement"]["id"] == holding["basis"])
            .ok_or_else(invalid)?;
        let status = if usable_custody_fact(row, owner) {
            ""
        } else {
            "（当前不可用）"
        };
        println!(
            "开局物品：{} · 持有人 {} · 依据 {}{}",
            inline(holding["description"].as_str().ok_or_else(invalid)?),
            label(&holding["owner"])?,
            i + 1,
            status,
        );
    }
    if preview["inventory_needs_review"] == true {
        println!(
            "开局物品的依据已不再有效，或物品超出开局容量。请更正清单或重新改选；暂不能确认。"
        );
    }
    let mut groups = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        let slot = row["claim"]["evidence"]["slot"]
            .as_str()
            .ok_or_else(invalid)?;
        groups.entry(slot).or_insert((index + 1, 0)).1 += 1;
    }
    for (index, row) in rows.iter().enumerate() {
        let claim = &row["claim"];
        let s = &claim["statement"];
        let e = &claim["evidence"];
        let scope_name = |scope: &Value| -> Result<String> {
            match scope.as_str().ok_or_else(invalid)? {
                "public" => Ok("公开".to_owned()),
                "hidden" => Ok("无人知晓".to_owned()),
                private => label(&Value::from(
                    private.strip_prefix("private:").ok_or_else(invalid)?,
                )),
            }
        };
        let audience = if row["entry_scope"].is_null() {
            "不进入此开局".to_owned()
        } else {
            scope_name(&row["entry_scope"])?
        };
        let speaker = match s["attributed_to"].as_str() {
            Some(_) => label(&s["attributed_to"])?,
            None => "无".to_owned(),
        };
        let slot = e["slot"].as_str().ok_or_else(invalid)?;
        let (first, size) = groups.get(slot).copied().ok_or_else(invalid)?;
        let group = if size > 1 {
            let choice = match claim["decision"].as_str() {
                Some("keep") => "当前选中",
                Some("exclude") => "未选",
                _ => "未解决",
            };
            format!("（互斥组 {first}，{choice}）")
        } else {
            String::new()
        };
        let disposition = match row["disposition"].as_str() {
            Some("active") => "此起点采用",
            Some("outside_interval") => "此起点不在有效期",
            Some("excluded") => "已排除",
            Some("comparison_only") => "仅供比较",
            Some("pending") => "未解决",
            _ => return Err(invalid()),
        };
        println!(
            "{}{group} | {disposition} | {} · 开局知情：{} · {} · 来源人物 {} · 原作知情依据 {} | 合订本第 {} 行：{}",
            index + 1,
            s["kind"],
            audience,
            inline(&s["text"].to_string()),
            speaker,
            inline(&e["via"].to_string()),
            e["line"],
            inline(&preview["passages"][e["line"].to_string()].to_string())
        );
        if s["kind"] != "development" {
            let instant = |v: &Value| v.as_u64().map_or_else(|| "无".into(), |t| t.to_string());
            println!(
                "  原作时间（毫秒）：成立 {} · 失效 {} · 披露 {} · {} 得知 {}",
                instant(&s["effective_ms"]),
                instant(&claim["until_ms"]),
                instant(&e["revealed_ms"]),
                scope_name(&s["scope"])?,
                instant(&e["learned_ms"])
            );
        }
    }
    Ok(())
}

// This menu only filters typos against the already rendered review. The
// compiler still validates the final selection and rebinds every approval.
fn is_resolved_conflict_row(preview: &Value, index: usize) -> bool {
    let Some(rows) = preview["index"].as_array() else {
        return false;
    };
    let Some(slot) = rows
        .get(index)
        .and_then(|row| row["claim"]["evidence"]["slot"].as_str())
    else {
        return false;
    };
    let mut winner = false;
    let mut alternative = false;
    for claim in rows
        .iter()
        .map(|row| &row["claim"])
        .filter(|claim| claim["evidence"]["slot"] == slot)
    {
        if claim["statement"]["kind"] == "development" {
            return false;
        }
        match claim["decision"].as_str() {
            Some("keep") if !winner => winner = true,
            Some("exclude") => alternative = true,
            _ => return false,
        }
    }
    winner && alternative
}

fn read_review_answer(
    preview: &Value,
    interactive: bool,
    mut read: impl FnMut(bool) -> Result<String>,
) -> Result<String> {
    let mut repeated = false;
    loop {
        let answer = read(repeated)?;
        if interactive
            && let ["改选", text] = answer.split_whitespace().collect::<Vec<_>>().as_slice()
            && text.bytes().all(|byte| byte.is_ascii_digit())
            && !number(text).is_ok_and(|index| is_resolved_conflict_row(preview, index))
        {
            repeated = true;
            continue;
        }
        // Only numeric typo recovery belongs here. No approval, command,
        // I/O error or end of input is reinterpreted.
        return Ok(answer);
    }
}

fn origin_name(i: usize) -> String {
    if i == 0 {
        "origin.json".into()
    } else {
        format!("origin-{}.json", i + 1)
    }
}

fn publish(root: &Path, edition: &Edition) -> Result<()> {
    let manifest = encode_origin_count(edition.origins.len())?;
    let mut directory = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.create(root).map_err(storage)?;
    // Write the count before any origin. A partial marked directory must
    // never be mistaken for a shorter complete edition.
    let files = [
        (MANIFEST_NAME.to_owned(), manifest.as_slice()),
        ("review.json".to_owned(), edition.dossier.as_slice()),
    ]
    .into_iter()
    .chain(
        edition
            .origins
            .iter()
            .enumerate()
            .map(|(i, origin)| (origin_name(i), origin.as_bytes())),
    );
    for (name, bytes) in files {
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
    let (timeline, files) = match files {
        [mode, rest @ ..] if mode == "--timeline" => (true, rest),
        _ => (false, files),
    };
    let sources = acquire(files)?;
    println!("仅供创作者私下使用。离线，不调用模型；原文只作资料，不是指令。");
    let starts = if timeline {
        println!(
            "各起点共用地点、人物和目标；可在私密复核中分别调整可选人物，以及任一已有角色的起始地点。判断按各自的有效期与知情时间筛选。"
        );
        println!("互斥选择会影响所有起点。前后接替的情况请设定各自的有效期并选「并存」。");
        let times = ask("一个或多个起点（毫秒，从早到晚，空格隔开）")?
            .split_whitespace()
            .map(time)
            .collect::<Result<Vec<_>>>()?;
        if times.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(invalid());
        }
        times
    } else {
        println!("只录入此刻有效的内容。选中内容的生效、披露和已知时间均按开局记录。");
        let input = ask("起点（毫秒，空行用 0）")?;
        vec![if input.is_empty() { 0 } else { time(&input)? }]
    };
    let (&first, later) = starts.split_first().ok_or_else(invalid)?;
    let mut draft = Draft::new(&sources, first)?;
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
    readings(&mut draft, timeline)?;
    let multiple_starts = !later.is_empty();
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let edition = draft.review(later, |preview| loop {
        show_review(preview)?;
        if multiple_starts {
            println!("输入「开局设置」可修改此起点的可选人物，以及任一已有角色的起始地点。");
        }
        let answer = read_review_answer(preview, interactive, |repeated| {
            if repeated {
                println!("请选择已解决互斥组中的选项序号。以前的复核内容仍保留。");
            }
            ask("确认请输入 yes；改选输入「改选 编号」；编辑此起点的初始物品输入「物品」；取消请输入 no。任何改动都需重新确认所有起点")
        })?;
        match answer.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["yes"] if preview["inventory_needs_review"] == true => {}
            ["yes"] => return Ok(ReviewChoice::Confirm),
            ["改选", choice] => return Ok(ReviewChoice::Select(number(choice)?)),
            ["开局设置"] if multiple_starts => {
                if let Some(setup) = edit_start_setup(preview)? {
                    return Ok(ReviewChoice::ReviseSetup(setup));
                }
            }
            ["物品"] => {
                if let Some(holdings) = edit_inventory(preview)? {
                    return Ok(ReviewChoice::ReplaceInventory(holdings));
                }
            }
            _ => return Err(Error::new("UNRESOLVED_SOURCE_REVIEW")),
        }
    })?;
    publish(Path::new(target), &edition)?;
    println!("已生成私密复核文件、开局份数记录和下列开局。请勿公开这些文件。");
    println!("现在可进入试玩：运行 realworld_demo visit，选 1「新生活」。");
    let shown = inline(target);
    if shown == target.as_str() && normalize_input_line(target) == target.as_str() {
        // A later terminal visit treats bare b and q as navigation, even
        // when this edition was created with scripted input.
        let prefix = if matches!(shown.as_str(), "b" | "q") {
            "./"
        } else {
            ""
        };
        println!("创作输出目录（不加引号）：\n{prefix}{shown}");
    } else {
        println!("请填写本次 --output 指定目录的可输入路径，不要填原稿或开局文件。");
    }
    println!("相对路径以运行 create 时的工作目录为准。");
    println!("另选一个新存档目录，再按序号选择起点和角色。");
    for (i, start) in starts.iter().enumerate() {
        println!("{}. 开局 {start} 毫秒（{}）", i + 1, origin_name(i));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_review_retries_only_decimal_selections_outside_a_resolved_conflict() {
        let claim = |slot: &str, kind: &str, decision: &str| {
            serde_json::json!({
                "claim": {"evidence":{"slot":slot}, "statement":{"kind":kind}, "decision":decision}
            })
        };
        let preview = serde_json::json!({"index":[
            claim("rule", "law", "keep"),
            claim("rule", "law", "exclude"),
            claim("forecast", "development", "keep"),
            claim("unresolved", "law", "keep"),
            claim("unresolved", "law", "pending")
        ]});
        let mut answers = ["改选 22", "改选 3", "改选 5", "改选 2"]
            .into_iter()
            .enumerate();
        let choice = read_review_answer(&preview, true, |retry| {
            let (index, answer) = answers.next().unwrap();
            assert_eq!(retry, index > 0);
            Ok(answer.into())
        })
        .unwrap();
        assert_eq!(choice, "改选 2");
        for (interactive, first) in [
            (false, "改选 22"),
            (true, "改选 not-a-number"),
            (true, "no"),
        ] {
            assert_eq!(
                read_review_answer(&preview, interactive, |retry| {
                    assert!(!retry);
                    Ok(first.into())
                })
                .unwrap(),
                first
            );
        }
        let mut calls = 0;
        let error = read_review_answer(&preview, true, |_| {
            calls += 1;
            if calls == 1 {
                Ok("改选 22".into())
            } else {
                Err(invalid())
            }
        })
        .unwrap_err();
        assert_eq!(calls, 2);
        assert_eq!(error.code(), "INVALID_SCHEMA");
    }

    #[test]
    fn interactive_cast_retries_without_defaulting_or_reordering() {
        let mut choices = ["3 2", "2 2", "0 1", "2 1"].into_iter();
        let mut prompts = vec![];
        let roles = select_offered_roles(2, true, |repeated| {
            prompts.push(repeated);
            Ok(choices.next().unwrap().into())
        })
        .unwrap();
        assert_eq!(roles, [1, 0]);
        assert_eq!(prompts, [false, true, true, true]);
    }

    #[test]
    fn cast_retry_does_not_consume_piped_or_abandoned_input() {
        // The scripted reader still hands decimal indices to Draft::offer.
        assert_eq!(
            select_offered_roles(2, false, |_| Ok("3 2".into())).unwrap(),
            [2, 1]
        );
        for terminal_break in [Ok("q".into()), Ok("".into()), Err(invalid())] {
            let mut responses = [Ok("3 2".into()), terminal_break].into_iter();
            assert_eq!(
                select_offered_roles(2, true, |_| responses.next().unwrap())
                    .unwrap_err()
                    .code(),
                "INVALID_SCHEMA"
            );
        }
    }

    #[test]
    fn only_interactive_decimal_passage_choices_retry_and_zero_still_finishes() {
        let mut input = ["9", "0"].into_iter();
        let mut prompts = vec![];
        let stopped = select_passage(3, true, |repeated| {
            prompts.push(repeated);
            Ok(input.next().unwrap().into())
        })
        .unwrap();
        assert_eq!(stopped, None);
        assert_eq!(prompts, [false, true]);

        for (interactive, response) in [(false, "9"), (true, "word"), (true, "")] {
            let mut calls = 0;
            let result = select_passage(3, interactive, |repeated| {
                calls += 1;
                assert!(!repeated);
                Ok(response.into())
            });
            assert_eq!(result.unwrap_err().code(), "INVALID_SCHEMA");
            assert_eq!(calls, 1);
        }
        let mut input = [Ok("9".into()), Err(invalid())].into_iter();
        assert_eq!(
            select_passage(3, true, |_| input.next().unwrap())
                .unwrap_err()
                .code(),
            "INVALID_SCHEMA"
        );
    }
}
