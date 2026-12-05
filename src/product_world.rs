//! Synthetic archive material and offline initialization.
use crate::{
    Action, ActionIntent, ActionStep, AuthContext, Error, OpenAcceptedEvent, OpenProposal,
    OpenRuntime, OpenSubmissionStatus, ResearchCommitRequest, ResearchWorldPack, Result,
    WorldPackSnapshot, WorldRule,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const PRODUCT_WORLD_ID: &str = "product-demo-archive-v1";
pub const ARCHIVE_WORLD_ID: &str = PRODUCT_WORLD_ID;
pub const MOUNTAIN_INN_WORLD_ID: &str = "product-demo-snowbound-mountain-inn-v1";
pub const SNOWBOUND_INN_WORLD_ID: &str = MOUNTAIN_INN_WORLD_ID;
pub const PRODUCT_NPC_IDS: [&str; 5] = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"];
pub const PRODUCT_LOCATION_IDS: [&str; 3] = ["loc-commons", "loc-mirror", "loc-archive"];
pub static PRODUCT_WORLD_IDS: &[&str] = &[PRODUCT_WORLD_ID, MOUNTAIN_INN_WORLD_ID];
pub const PRODUCT_SEED_MODE: &str = "SEED/NOT_LIVE";
pub const ARCHIVE_KEY_ID: &str = "archive-key";
pub const ARCHIVE_CABINET_ID: &str = "archive-cabinet";
pub const SEALED_RECORD_ID: &str = "sealed-record";
pub const ARCHIVE_UNLOCK_AFFORDANCE: &str = "use_lawful_key_on_established_lock";
pub const PRODUCT_UNSUPPORTED: &[&str] = &[
    "OPEN_BLOCKED: cabinet registration authorization and archive record access",
    "UNSUPPORTED: authority-level location checks for cabinet unlock and communication",
    "UNSUPPORTED: recipient inventory observation for typed TRANSFER",
];

const SEED_ACTOR: &str = "product-seed";
const SEED_REF: &str = "product:archive:SEED/NOT_LIVE";
const LOCATIONS: [(&str, &str, &str); 3] = [
    ("loc-commons", "门厅", "旧图书馆入口，访客可在此询问。"),
    ("loc-mirror", "阅览室", "档案查阅申请在此登记。"),
    ("loc-archive", "档案室", "存放封存档案。"),
];
pub(crate) const ROUTES: [(&str, &str); 4] = [
    ("loc-commons", "loc-mirror"),
    ("loc-mirror", "loc-commons"),
    ("loc-mirror", "loc-archive"),
    ("loc-archive", "loc-mirror"),
];
const ACTORS: [(&str, &str, &str, &str); 6] = [
    ("player", "访客", "访客", "loc-commons"),
    ("npc-a", "林岑", "值班档案员", "loc-commons"),
    ("npc-b", "顾衡", "调查者", "loc-mirror"),
    ("npc-c", "唐沐", "研究助理", "loc-mirror"),
    ("npc-d", "许澄", "管理员", "loc-archive"),
    ("npc-e", "周遥", "编目员", "loc-archive"),
];
#[derive(Debug, Clone, Copy)]
struct ObjectSpec {
    id: &'static str,
    kind: &'static str,
    name: &'static str,
    profile: &'static str,
    seed_profile: &'static str,
    entity_rule_text: Option<&'static str>,
    location: Option<&'static str>,
    initial_owner: Option<&'static str>,
    owner_rule_text: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
struct EnvironmentSpec {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    initial_state: &'static str,
    change_rule: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct ConflictSpec {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    sides: &'static str,
    stakes: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct SemanticRuleSpec {
    id: &'static str,
    text: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct AffordanceSpec {
    target_id: &'static str,
    affordance_id: &'static str,
    text: &'static str,
    owner: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
struct InitialFactSpec {
    key: &'static str,
    source_ref: &'static str,
    subject: &'static str,
    predicate: &'static str,
    object_kind: &'static str,
    object_value: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct AdditionalRuleSpec {
    rule_ref: &'static str,
    text: &'static str,
    owner: Option<&'static str>,
}

#[derive(Clone, Copy)]
struct InteractionShortcut {
    target_id: &'static str,
    affordance_id: &'static str,
    phrases: &'static [&'static str],
}

struct PlayerVocabularySpec {
    location_aliases: &'static [(&'static str, &'static [&'static str])],
    investigations: &'static [InteractionShortcut],
    interactions: &'static [InteractionShortcut],
    transfer_items: &'static [(&'static str, &'static [&'static str])],
    transfer_recipients: &'static [&'static str],
}

struct WorldDefinition {
    world_id: &'static str,
    revision: &'static str,
    seed_actor: &'static str,
    seed_ref: &'static str,
    seed_mode: &'static str,
    npc_ids: &'static [&'static str],
    location_ids: &'static [&'static str],
    locations: &'static [(&'static str, &'static str, &'static str)],
    routes: &'static [(&'static str, &'static str)],
    actors: &'static [(&'static str, &'static str, &'static str, &'static str)],
    profiles: &'static [(
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    )],
    objects: &'static [ObjectSpec],
    environments: &'static [EnvironmentSpec],
    conflicts: &'static [ConflictSpec],
    semantic_rules: &'static [SemanticRuleSpec],
    affordances: &'static [AffordanceSpec],
    affordance_rule_order: &'static [(&'static str, &'static str)],
    initial_facts: &'static [InitialFactSpec],
    entity_rule_ids: &'static [&'static str],
    additional_rules: &'static [AdditionalRuleSpec],
    extended_material: bool,
    player_vocabulary: PlayerVocabularySpec,
}

const ARCHIVE_PROFILES: [(&str, &str, &str, &str, &str); 5] = [
    (
        "npc-a",
        "保护档案，并帮助提出合理查阅理由的访客。",
        "你最初保管档案柜钥匙，希望核对登记后才允许查阅。",
        "审慎、重视职责",
        "",
    ),
    (
        "npc-b",
        "查明一份资料为何失踪，寻找知情者。",
        "起初你没有钥匙，也不知道谁持有钥匙。",
        "好奇、愿意询问",
        "",
    ),
    (
        "npc-c",
        "寻找愿意协助核对登记的人。",
        "登记表有一条尚未核对的记录，你不知道档案内容。",
        "合作、略急躁",
        "",
    ),
    (
        "npc-d",
        "保持阅览秩序，避免未经授权的交接。",
        "你需要核对来访理由，不知道调查者的私下目的。",
        "守规、重视证据",
        "",
    ),
    (
        "npc-e",
        "在合适的情况下向可信的人分享一条线索。",
        "你知道那份档案昨晚曾被重新编号，是否被人取走尚不确定。",
        "谨慎、有依据时愿意合作",
        "",
    ),
];

const ARCHIVE_OBJECT_SPECS: [ObjectSpec; 4] = [
    ObjectSpec {
        id: ARCHIVE_KEY_ID,
        kind: "item",
        name: "档案柜钥匙",
        profile: "一把只能开启档案柜的旧钥匙。",
        seed_profile: "档案柜钥匙",
        entity_rule_text: None,
        location: None,
        initial_owner: Some("npc-a"),
        owner_rule_text: Some(
            "SEED/NOT_LIVE 初始持有唯一档案柜钥匙。裁决器只批准当前所有人交接，交接只改变所有者。",
        ),
    },
    ObjectSpec {
        id: "note-paper",
        kind: "item",
        name: "随身纸条",
        profile: "一张由访客随身保管的纸条。",
        seed_profile: "随身纸条",
        entity_rule_text: None,
        location: None,
        initial_owner: Some("player"),
        owner_rule_text: Some("SEED/NOT_LIVE 初始持有随身纸条。"),
    },
    ObjectSpec {
        id: ARCHIVE_CABINET_ID,
        kind: "lock",
        name: "档案柜",
        profile: "存放封存档案的上锁柜体。",
        seed_profile: "档案柜",
        entity_rule_text: Some("档案柜。"),
        location: Some("loc-archive"),
        initial_owner: None,
        owner_rule_text: None,
    },
    ObjectSpec {
        id: SEALED_RECORD_ID,
        kind: "item",
        name: "封存档案",
        profile: "一份带有可见封条的封存档案。",
        seed_profile: "封存档案",
        entity_rule_text: Some("封存档案。"),
        location: Some("loc-archive"),
        initial_owner: None,
        owner_rule_text: None,
    },
];

const ARCHIVE_AFFORDANCES: [AffordanceSpec; 4] = [
    AffordanceSpec {
        target_id: "note-paper",
        affordance_id: "inspect_note",
        text: "检查随身纸条并记录调查结果。",
        owner: None,
    },
    AffordanceSpec {
        target_id: ARCHIVE_CABINET_ID,
        affordance_id: "inspect",
        text: "查看档案柜的外部登记标记。",
        owner: None,
    },
    AffordanceSpec {
        target_id: ARCHIVE_CABINET_ID,
        affordance_id: ARCHIVE_UNLOCK_AFFORDANCE,
        text: "INTERACT archive-cabinet / use_lawful_key_on_established_lock 只改变锁状态。查阅登记和档案内容访问 OPEN_BLOCKED。",
        owner: Some("npc-a"),
    },
    AffordanceSpec {
        target_id: SEALED_RECORD_ID,
        affordance_id: "inspect",
        text: "检查封存档案的可见封条。",
        owner: None,
    },
];
const ARCHIVE_ENTITY_RULE_IDS: [&str; 2] = [SEALED_RECORD_ID, ARCHIVE_CABINET_ID];
const ARCHIVE_AFFORDANCE_RULE_ORDER: [(&str, &str); 4] = [
    (ARCHIVE_CABINET_ID, ARCHIVE_UNLOCK_AFFORDANCE),
    ("note-paper", "inspect_note"),
    (ARCHIVE_CABINET_ID, "inspect"),
    (SEALED_RECORD_ID, "inspect"),
];

const ARCHIVE_INITIAL_FACTS: [InitialFactSpec; 3] = [
    InitialFactSpec {
        key: "record-container",
        source_ref: SEED_REF,
        subject: SEALED_RECORD_ID,
        predicate: "contained_in",
        object_kind: "ref",
        object_value: ARCHIVE_CABINET_ID,
    },
    InitialFactSpec {
        key: "record-location",
        source_ref: SEED_REF,
        subject: SEALED_RECORD_ID,
        predicate: "located_at",
        object_kind: "ref",
        object_value: "loc-archive",
    },
    InitialFactSpec {
        key: "cabinet-location",
        source_ref: SEED_REF,
        subject: ARCHIVE_CABINET_ID,
        predicate: "located_at",
        object_kind: "ref",
        object_value: "loc-archive",
    },
];

const ARCHIVE_ADDITIONAL_RULES: [AdditionalRuleSpec; 2] = [
    AdditionalRuleSpec {
        rule_ref: "lock-state:archive-cabinet:locked",
        text: "SEED/NOT_LIVE 初始上锁。",
        owner: Some(SEED_ACTOR),
    },
    AdditionalRuleSpec {
        rule_ref: "lock-key:archive-cabinet:archive-key",
        text: "档案柜要求合法持有 archive-key。",
        owner: Some("npc-a"),
    },
];

const MOUNTAIN_NPC_IDS: [&str; 5] = [
    "keeper-yan",
    "guide-rong",
    "herbalist-luo",
    "courier-shi",
    "miner-han",
];
const MOUNTAIN_LOCATION_IDS: [&str; 3] = ["loc-snowpass", "loc-inn", "loc-stable"];
const MOUNTAIN_LOCATIONS: [(&str, &str, &str); 3] = [
    (
        "loc-snowpass",
        "霜脊山口",
        "被风雪反复覆盖的山口，旧信标立在断崖边。",
    ),
    (
        "loc-inn",
        "回声岭旅店",
        "石木结构的偏僻旅店，炉火和储煤决定谁能撑过夜晚。",
    ),
    (
        "loc-stable",
        "风口马厩",
        "半塌的马厩连着废矿旧道，风雪里仍能听见金属碰撞声。",
    ),
];
const MOUNTAIN_ROUTES: [(&str, &str); 4] = [
    ("loc-snowpass", "loc-inn"),
    ("loc-inn", "loc-snowpass"),
    ("loc-inn", "loc-stable"),
    ("loc-stable", "loc-inn"),
];
const MOUNTAIN_ACTORS: [(&str, &str, &str, &str); 6] = [
    ("player", "旅客", "临时投宿者", "loc-inn"),
    ("keeper-yan", "裴照", "旅店掌柜", "loc-inn"),
    ("guide-rong", "桑岚", "失联向导", "loc-snowpass"),
    ("herbalist-luo", "闻秋", "草药师", "loc-inn"),
    ("courier-shi", "陆峤", "被困信使", "loc-stable"),
    ("miner-han", "陶砚", "废矿看守", "loc-stable"),
];
const MOUNTAIN_PROFILES: [(&str, &str, &str, &str, &str); 5] = [
    (
        "keeper-yan",
        "让旅店撑过封山夜，并保住最后一批炉煤。",
        "账册少了三页；昨夜有人从后门搬走过一袋煤。",
        "精打细算、对陌生人客气但不轻信",
        "你藏起了一页登记簿，担心它会证明你曾替某人改过投宿时间。",
    ),
    (
        "guide-rong",
        "找回山口信标的燃料，让被困者知道安全窗口。",
        "雪崩前听见废矿方向有三次爆响，声音不像自然落石。",
        "警觉、熟悉山势、厌恶含糊承诺",
        "你认出这场雪崩的裂口与旧采矿道相连，却没有告诉掌柜。",
    ),
    (
        "herbalist-luo",
        "救治冻伤者，并把仅剩的药材分给最需要的人。",
        "药箱只够再救两个人；蓝铃草的气味曾在马厩附近出现。",
        "温和、坚持按伤势排序救治",
        "你把最后一支止痛针留给了一个没有登记的客人。",
    ),
    (
        "courier-shi",
        "把山下的红蜡密信交到指定收件人手里。",
        "密信要求暂时封闭废矿旧道，但收件人姓名被雪水晕开。",
        "急于完成任务、害怕遗失证据",
        "你知道信封里夹着一枚旧矿徽，交信前不能让任何人看见。",
    ),
    (
        "miner-han",
        "守住废矿入口，避免有人在暴雪中误入暖洞。",
        "旧矿里有一条仍通风的暖道，入口被新雪掩住。",
        "沉默、护短、愿意用实际行动帮忙",
        "你私下把一只备用氧气罐放进暖道，没向任何人登记。",
    ),
];
const MOUNTAIN_OBJECTS: [ObjectSpec; 6] = [
    ObjectSpec {
        id: "coal-sack",
        kind: "resource",
        name: "炉煤袋",
        profile: "旅店最后三袋可计量的炉煤，消耗会改变火塘状态。",
        seed_profile: "炉煤袋。旅店最后三袋可计量的炉煤，消耗会改变火塘状态。",
        entity_rule_text: Some("旅店最后三袋可计量的炉煤。"),
        location: Some("loc-inn"),
        initial_owner: Some("keeper-yan"),
        owner_rule_text: Some("SEED/NOT_LIVE 初始由掌柜登记保管；煤的消耗必须有行动依据。"),
    },
    ObjectSpec {
        id: "storm-lantern",
        kind: "resource",
        name: "风暴灯",
        profile: "能在强风中维持短时照明的旧信标灯。",
        seed_profile: "风暴灯。能在强风中维持短时照明的旧信标灯。",
        entity_rule_text: Some("能在强风中维持短时照明的旧信标灯。"),
        location: Some("loc-snowpass"),
        initial_owner: Some("guide-rong"),
        owner_rule_text: Some("SEED/NOT_LIVE 初始由向导保管；灯油余量可以随行动变化。"),
    },
    ObjectSpec {
        id: "herbal-kit",
        kind: "resource",
        name: "冻伤药箱",
        profile: "只够处理少数重伤者的草药与针剂。",
        seed_profile: "冻伤药箱。只够处理少数重伤者的草药与针剂。",
        entity_rule_text: Some("只够处理少数重伤者的草药与针剂。"),
        location: Some("loc-inn"),
        initial_owner: Some("herbalist-luo"),
        owner_rule_text: Some("SEED/NOT_LIVE 初始由草药师保管；救治先后需要可解释。"),
    },
    ObjectSpec {
        id: "sealed-letter",
        kind: "resource",
        name: "红蜡密信",
        profile: "封蜡未破、收件人字迹被雪水晕开的信件。",
        seed_profile: "红蜡密信。封蜡未破、收件人字迹被雪水晕开的信件。",
        entity_rule_text: Some("封蜡未破、收件人字迹被雪水晕开的信件。"),
        location: Some("loc-stable"),
        initial_owner: Some("courier-shi"),
        owner_rule_text: Some("SEED/NOT_LIVE 初始由信使保管；拆封不是默认许可。"),
    },
    ObjectSpec {
        id: "mine-key",
        kind: "resource",
        name: "废矿铜钥",
        profile: "一把能打开废矿旧道栅门的铜制钥匙。",
        seed_profile: "废矿铜钥。一把能打开废矿旧道栅门的铜制钥匙。",
        entity_rule_text: Some("一把能打开废矿旧道栅门的铜制钥匙。"),
        location: Some("loc-stable"),
        initial_owner: Some("miner-han"),
        owner_rule_text: Some("SEED/NOT_LIVE 初始由矿道看守保管；开启旧道需要新证据。"),
    },
    ObjectSpec {
        id: "guest-ledger",
        kind: "item",
        name: "旅客登记簿",
        profile: "记录投宿时间、煤炭分配与离店许可的厚册。",
        seed_profile: "旅客登记簿。记录投宿时间、煤炭分配与离店许可的厚册。",
        entity_rule_text: Some("记录投宿时间、煤炭分配与离店许可的厚册。"),
        location: Some("loc-inn"),
        initial_owner: Some("keeper-yan"),
        owner_rule_text: Some("SEED/NOT_LIVE 初始由掌柜保管；登记修改必须留下依据。"),
    },
];
const MOUNTAIN_ENTITY_RULE_IDS: [&str; 6] = [
    "coal-sack",
    "storm-lantern",
    "herbal-kit",
    "sealed-letter",
    "mine-key",
    "guest-ledger",
];
const MOUNTAIN_AFFORDANCE_RULE_ORDER: [(&str, &str); 7] = [
    ("coal-sack", "inspect_supply"),
    ("storm-lantern", "light_beacon"),
    ("herbal-kit", "treat_frostbite"),
    ("sealed-letter", "inspect_seal"),
    ("guest-ledger", "compare_entries"),
    ("mine-key", "assess_old_road"),
    ("env-hearth", "tend_hearth"),
];
const MOUNTAIN_ENVIRONMENTS: [EnvironmentSpec; 3] = [
    EnvironmentSpec {
        id: "env-weather",
        name: "风雪强度",
        description: "山口风向、降雪与能见度的综合环境状态。",
        initial_state: "暴雪仍在增强",
        change_rule: "可因等待、山口观测或新的天气事实变为减弱、短暂平静或再次封闭。",
    },
    EnvironmentSpec {
        id: "env-passage",
        name: "山口通行",
        description: "霜脊山口是否存在可验证的安全通路。",
        initial_state: "封闭，只有旅店与马厩之间的旧路可尝试",
        change_rule: "必须由位置收据、向导观察或新的雪崩事实改变，传闻不能直接开放道路。",
    },
    EnvironmentSpec {
        id: "env-hearth",
        name: "旅店火塘",
        description: "火塘的余温受煤炭消耗与照料行动影响。",
        initial_state: "低火，只能维持一小段时间",
        change_rule: "可因补煤、添柴、等待或分配冲突改变为稳定、将熄或熄灭。",
    },
];
const MOUNTAIN_CONFLICTS: [ConflictSpec; 3] = [
    ConflictSpec {
        id: "coal-ration",
        title: "炉煤分配",
        description: "有限炉煤应优先供给登记客人、伤者，还是留给可能的救援信标。",
        sides: "掌柜、草药师、向导与所有投宿者",
        stakes: "一夜的取暖、救治机会和山口求救窗口",
    },
    ConflictSpec {
        id: "signal-truth",
        title: "信标与爆响",
        description: "山口信标的燃料是否该用于求救，以及废矿爆响是否意味着旧道有危险。",
        sides: "向导、矿道看守与携信使者",
        stakes: "短暂安全窗口、旧道封锁和谁能承担误导责任",
    },
    ConflictSpec {
        id: "ledger-witness",
        title: "登记簿缺页",
        description: "缺失的投宿记录可能改变煤炭分配与密信交接的可信时间线。",
        sides: "掌柜、信使、旅客与持有私密信息的角色",
        stakes: "谁被视为已登记、谁能获得资源，以及秘密是否公开",
    },
];
const MOUNTAIN_SEMANTIC_RULES: [SemanticRuleSpec; 5] = [
    SemanticRuleSpec {
        id: "shelter-obligation",
        text: "暴雪封山期间，旅店先保障已登记留宿者的基本取暖，再讨论离店或远行。",
    },
    SemanticRuleSpec {
        id: "resource-scarcity",
        text: "煤、药、灯油等资源可以因有依据的行动减少、转移或耗尽，变化必须留下可追溯事实。",
    },
    SemanticRuleSpec {
        id: "route-uncertainty",
        text: "道路是否可通行随环境事实变化；口头传闻不是通行证明，位置收据优先于推测。",
    },
    SemanticRuleSpec {
        id: "secret-boundary",
        text: "角色秘密不是公共事实；只有持有者的授权收据或公开对话能改变可见范围。",
    },
    SemanticRuleSpec {
        id: "conflict-reconciliation",
        text: "证据不足时保持冲突未决，不自动替任何一方定罪，也不把私密动机写入公共环境。",
    },
];
const MOUNTAIN_AFFORDANCES: [AffordanceSpec; 7] = [
    AffordanceSpec {
        target_id: "coal-sack",
        affordance_id: "inspect_supply",
        text: "检查炉煤余量并记录当前分配依据。",
        owner: None,
    },
    AffordanceSpec {
        target_id: "storm-lantern",
        affordance_id: "light_beacon",
        text: "尝试点亮信标灯；是否消耗灯油由环境和资源事实决定。",
        owner: None,
    },
    AffordanceSpec {
        target_id: "herbal-kit",
        affordance_id: "treat_frostbite",
        text: "按伤势证据使用冻伤药箱。",
        owner: None,
    },
    AffordanceSpec {
        target_id: "sealed-letter",
        affordance_id: "inspect_seal",
        text: "检查红蜡密信外观，不默认拆封。",
        owner: None,
    },
    AffordanceSpec {
        target_id: "guest-ledger",
        affordance_id: "compare_entries",
        text: "核对登记簿的投宿、煤炭和离店记录。",
        owner: None,
    },
    AffordanceSpec {
        target_id: "mine-key",
        affordance_id: "assess_old_road",
        text: "评估废矿旧道是否具备新的开启依据。",
        owner: None,
    },
    AffordanceSpec {
        target_id: "env-hearth",
        affordance_id: "tend_hearth",
        text: "添煤或整理火塘，让火塘环境状态发生有依据的变化。",
        owner: None,
    },
];
const MOUNTAIN_INITIAL_FACTS: [InitialFactSpec; 8] = [
    InitialFactSpec {
        key: "weather-state",
        source_ref: "environment:env-weather",
        subject: "env-weather",
        predicate: "environment_state",
        object_kind: "text",
        object_value: "暴雪仍在增强",
    },
    InitialFactSpec {
        key: "passage-state",
        source_ref: "environment:env-passage",
        subject: "env-passage",
        predicate: "environment_state",
        object_kind: "text",
        object_value: "封闭，只有旅店与马厩之间的旧路可尝试",
    },
    InitialFactSpec {
        key: "hearth-state",
        source_ref: "environment:env-hearth",
        subject: "env-hearth",
        predicate: "environment_state",
        object_kind: "text",
        object_value: "低火，只能维持一小段时间",
    },
    InitialFactSpec {
        key: "coal-location",
        source_ref: "resource:coal-sack",
        subject: "coal-sack",
        predicate: "located_at",
        object_kind: "ref",
        object_value: "loc-inn",
    },
    InitialFactSpec {
        key: "lantern-location",
        source_ref: "resource:storm-lantern",
        subject: "storm-lantern",
        predicate: "located_at",
        object_kind: "ref",
        object_value: "loc-snowpass",
    },
    InitialFactSpec {
        key: "medicine-location",
        source_ref: "resource:herbal-kit",
        subject: "herbal-kit",
        predicate: "located_at",
        object_kind: "ref",
        object_value: "loc-inn",
    },
    InitialFactSpec {
        key: "letter-location",
        source_ref: "resource:sealed-letter",
        subject: "sealed-letter",
        predicate: "located_at",
        object_kind: "ref",
        object_value: "loc-stable",
    },
    InitialFactSpec {
        key: "mine-key-location",
        source_ref: "resource:mine-key",
        subject: "mine-key",
        predicate: "located_at",
        object_kind: "ref",
        object_value: "loc-stable",
    },
];

const NO_RULES: [AdditionalRuleSpec; 0] = [];
const NO_SEMANTIC_RULES: [SemanticRuleSpec; 0] = [];
const NO_ENVIRONMENTS: [EnvironmentSpec; 0] = [];
const NO_CONFLICTS: [ConflictSpec; 0] = [];

static ARCHIVE_DEFINITION: WorldDefinition = WorldDefinition {
    world_id: PRODUCT_WORLD_ID,
    revision: "1",
    seed_actor: SEED_ACTOR,
    seed_ref: SEED_REF,
    seed_mode: PRODUCT_SEED_MODE,
    npc_ids: &PRODUCT_NPC_IDS,
    location_ids: &PRODUCT_LOCATION_IDS,
    locations: &LOCATIONS,
    routes: &ROUTES,
    actors: &ACTORS,
    profiles: &ARCHIVE_PROFILES,
    objects: &ARCHIVE_OBJECT_SPECS,
    environments: &NO_ENVIRONMENTS,
    conflicts: &NO_CONFLICTS,
    semantic_rules: &NO_SEMANTIC_RULES,
    affordances: &ARCHIVE_AFFORDANCES,
    affordance_rule_order: &ARCHIVE_AFFORDANCE_RULE_ORDER,
    initial_facts: &ARCHIVE_INITIAL_FACTS,
    entity_rule_ids: &ARCHIVE_ENTITY_RULE_IDS,
    additional_rules: &ARCHIVE_ADDITIONAL_RULES,
    extended_material: false,
    player_vocabulary: PlayerVocabularySpec {
        location_aliases: &[
            ("loc-commons", &["入口", "大厅", "commons"]),
            ("loc-mirror", &["镜厅", "mirror"]),
            ("loc-archive", &["档案库", "archive"]),
        ],
        investigations: &[
            InteractionShortcut {
                target_id: "note-paper",
                affordance_id: "inspect_note",
                phrases: &["纸条", "note-paper", "note"],
            },
            InteractionShortcut {
                target_id: ARCHIVE_CABINET_ID,
                affordance_id: "inspect",
                phrases: &["档案柜", "柜子", "cabinet"],
            },
            InteractionShortcut {
                target_id: SEALED_RECORD_ID,
                affordance_id: "inspect",
                phrases: &["封存档案", "sealed-record", "record"],
            },
        ],
        interactions: &[InteractionShortcut {
            target_id: ARCHIVE_CABINET_ID,
            affordance_id: ARCHIVE_UNLOCK_AFFORDANCE,
            phrases: &[
                "打开档案柜",
                "打开柜子",
                "解锁档案柜",
                "用钥匙打开",
                "unlock cabinet",
            ],
        }],
        transfer_items: &[(ARCHIVE_KEY_ID, &["钥匙"]), ("note-paper", &["纸条"])],
        transfer_recipients: &["npc-a", "npc-b", "npc-c"],
    },
};

static MOUNTAIN_INN_DEFINITION: WorldDefinition = WorldDefinition {
    world_id: MOUNTAIN_INN_WORLD_ID,
    revision: "1",
    seed_actor: SEED_ACTOR,
    seed_ref: "product:snowbound-mountain-inn:SEED/NOT_LIVE",
    seed_mode: PRODUCT_SEED_MODE,
    npc_ids: &MOUNTAIN_NPC_IDS,
    location_ids: &MOUNTAIN_LOCATION_IDS,
    locations: &MOUNTAIN_LOCATIONS,
    routes: &MOUNTAIN_ROUTES,
    actors: &MOUNTAIN_ACTORS,
    profiles: &MOUNTAIN_PROFILES,
    objects: &MOUNTAIN_OBJECTS,
    environments: &MOUNTAIN_ENVIRONMENTS,
    conflicts: &MOUNTAIN_CONFLICTS,
    semantic_rules: &MOUNTAIN_SEMANTIC_RULES,
    affordances: &MOUNTAIN_AFFORDANCES,
    affordance_rule_order: &MOUNTAIN_AFFORDANCE_RULE_ORDER,
    initial_facts: &MOUNTAIN_INITIAL_FACTS,
    entity_rule_ids: &MOUNTAIN_ENTITY_RULE_IDS,
    additional_rules: &NO_RULES,
    extended_material: true,
    player_vocabulary: PlayerVocabularySpec {
        location_aliases: &[
            ("loc-snowpass", &["雪口", "山口", "雪岭", "snowpass"]),
            ("loc-inn", &["旅店", "山间旅店", "客栈", "inn"]),
            ("loc-stable", &["马厩", "牲口棚", "stable"]),
        ],
        investigations: &[],
        interactions: &[],
        transfer_items: &[],
        transfer_recipients: &[],
    },
};

static WORLD_DEFINITIONS: &[&WorldDefinition] = &[&ARCHIVE_DEFINITION, &MOUNTAIN_INN_DEFINITION];

/// Read-only names and supported input shortcuts for one selected product world.
#[derive(Clone, Copy)]
pub(crate) struct PlayerVocabulary(&'static WorldDefinition);

impl PlayerVocabulary {
    pub(crate) fn location_names(self) -> impl Iterator<Item = &'static str> {
        self.0.locations.iter().map(|&(_, name, _)| name)
    }

    pub(crate) fn location_name(self, id: &str) -> Option<&'static str> {
        self.0
            .locations
            .iter()
            .find_map(|&(location, name, _)| (location == id).then_some(name))
    }

    pub(crate) fn actor_name(self, id: &str) -> Option<&'static str> {
        self.0
            .actors
            .iter()
            .find_map(|&(actor, name, _, _)| (actor == id).then_some(name))
    }

    pub(crate) fn location_id(self, text: &str) -> Option<&'static str> {
        self.0
            .locations
            .iter()
            .find_map(|&(id, name, _)| (text == id || text == name).then_some(id))
            .or_else(|| {
                self.0
                    .player_vocabulary
                    .location_aliases
                    .iter()
                    .find_map(|&(id, aliases)| aliases.contains(&text).then_some(id))
            })
    }

    pub(crate) fn investigation(self, text: &str) -> Option<(&'static str, &'static str)> {
        find_interaction(self.0.player_vocabulary.investigations, text)
    }

    pub(crate) fn interaction(self, text: &str) -> Option<(&'static str, &'static str)> {
        find_interaction(self.0.player_vocabulary.interactions, text)
    }

    pub(crate) fn transfer(
        self,
        item: &str,
        recipient: &str,
    ) -> Option<(&'static str, &'static str)> {
        let item = self
            .0
            .player_vocabulary
            .transfer_items
            .iter()
            .find_map(|&(id, phrases)| {
                phrases
                    .iter()
                    .any(|phrase| item.contains(phrase))
                    .then_some(id)
            })?;
        let recipient = self
            .0
            .player_vocabulary
            .transfer_recipients
            .iter()
            .copied()
            .find(|id| {
                recipient.contains(id)
                    || self
                        .actor_name(id)
                        .is_some_and(|name| recipient.contains(name))
            })?;
        Some((item, recipient))
    }
}

fn find_interaction(
    shortcuts: &[InteractionShortcut],
    text: &str,
) -> Option<(&'static str, &'static str)> {
    // Match in definition order to preserve the precedence of existing phrases.
    shortcuts.iter().find_map(|shortcut| {
        shortcut
            .phrases
            .iter()
            .any(|phrase| text.contains(phrase))
            .then_some((shortcut.target_id, shortcut.affordance_id))
    })
}

pub struct ProductWorldFixture {
    definition: &'static WorldDefinition,
    research_pack: ResearchWorldPack,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProductSeedSummary {
    pub mode: &'static str,
    pub world_id: String,
    pub branch_id: String,
    pub event_ids: Vec<String>,
    pub model_events: u64,
    pub unsupported: &'static [&'static str],
}

impl ProductWorldFixture {
    pub fn new() -> Result<Self> {
        Self::for_world_id(PRODUCT_WORLD_ID)
    }

    /// Select a product fixture by its stable world identifier.
    pub fn for_world_id(world_id: &str) -> Result<Self> {
        let definition = WORLD_DEFINITIONS
            .iter()
            .copied()
            .find(|definition| definition.world_id == world_id)
            .ok_or_else(|| Error::new("UNKNOWN_PRODUCT_WORLD"))?;
        let research_pack = build_research_pack(definition)?;
        let fixture = Self {
            definition,
            research_pack,
        };
        fixture.validate()?;
        Ok(fixture)
    }

    /// Alias for callers that prefer constructor-style naming.
    pub fn new_for_world_id(world_id: &str) -> Result<Self> {
        Self::for_world_id(world_id)
    }

    pub fn world_id(&self) -> &str {
        self.definition.world_id
    }

    pub(crate) fn player_vocabulary(&self) -> PlayerVocabulary {
        PlayerVocabulary(self.definition)
    }

    pub fn npc_ids(&self) -> &[&'static str] {
        self.definition.npc_ids
    }

    pub fn location_ids(&self) -> &[&'static str] {
        self.definition.location_ids
    }

    pub fn routes(&self) -> &[(&'static str, &'static str)] {
        self.definition.routes
    }

    pub fn is_actor(&self, id: &str) -> bool {
        id == "player" || self.definition.npc_ids.contains(&id)
    }

    /// The profile is private actor material. Callers must already be
    /// operating under the matching actor context.
    pub fn npc_profile(&self, actor_id: &str) -> Option<Value> {
        self.definition
            .profiles
            .iter()
            .find(|(id, _, _, _, _)| *id == actor_id)
            .map(|(_, goal, knowledge, disposition, _)| {
                json!({
                    "initial_goal": goal,
                    "initial_knowledge": knowledge,
                    "disposition": disposition,
                })
            })
    }

    pub fn public_material(&self) -> Value {
        public_material_for(self.definition)
    }

    pub fn is_seed_event(&self, event: &OpenAcceptedEvent) -> bool {
        event.world_id == self.world_id()
            && event
                .normalized_changes
                .iter()
                .any(|change| change.op_key.starts_with("product-seed-"))
    }

    pub fn open_pack(&self) -> &WorldPackSnapshot {
        &self.research_pack.pack
    }

    pub fn research_pack(&self) -> &ResearchWorldPack {
        &self.research_pack
    }

    pub fn validate(&self) -> Result<()> {
        self.research_pack.validate()?;
        let definition = self.definition;
        let mut ids = BTreeSet::new();
        let unique_ids = definition
            .location_ids
            .iter()
            .copied()
            .chain(definition.actors.iter().map(|(id, _, _, _)| *id))
            .chain(definition.objects.iter().map(|object| object.id))
            .chain(
                definition
                    .environments
                    .iter()
                    .map(|environment| environment.id),
            )
            .all(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
                    && ids.insert(id)
            });
        let mut location_terms = BTreeSet::new();
        let valid_location_terms = definition.locations.iter().all(|&(id, name, _)| {
            definition.location_ids.contains(&id)
                && !name.is_empty()
                && location_terms.insert(id)
                && location_terms.insert(name)
        }) && definition.player_vocabulary.location_aliases.iter().all(
            |&(id, aliases)| {
                definition.location_ids.contains(&id)
                    && aliases
                        .iter()
                        .all(|alias| !alias.is_empty() && location_terms.insert(alias))
            },
        );
        let valid_actor_shape = definition.actors.len() == definition.npc_ids.len() + 1
            && definition
                .actors
                .iter()
                .any(|(id, _, _, _)| *id == "player")
            && definition.npc_ids.iter().all(|id| {
                definition
                    .actors
                    .iter()
                    .any(|(actor_id, _, _, _)| actor_id == id)
            });
        let valid_positions = definition
            .actors
            .iter()
            .all(|(_, _, _, location)| definition.location_ids.contains(location));
        let valid_routes = definition.routes.iter().all(|&(from, to)| {
            from != to
                && definition.location_ids.contains(&from)
                && definition.location_ids.contains(&to)
                && definition.routes.contains(&(to, from))
        });
        let valid_object_locations = definition.objects.iter().all(|object| {
            object
                .location
                .is_none_or(|location| definition.location_ids.contains(&location))
        });
        let valid_owners = definition.objects.iter().all(|object| {
            object.initial_owner.is_none_or(|owner| {
                owner == "player" || definition.npc_ids.iter().any(|actor_id| *actor_id == owner)
            })
        });
        let profile_ids: BTreeSet<&str> = definition
            .profiles
            .iter()
            .map(|(id, _, _, _, _)| *id)
            .collect();
        let npc_ids: BTreeSet<&str> = definition.npc_ids.iter().copied().collect();
        let valid_profiles = profile_ids == npc_ids;
        let known_ids = ids.clone();
        let valid_facts = definition.initial_facts.iter().all(|fact| {
            (fact.object_kind == "ref" || fact.object_kind == "text")
                && !fact.source_ref.is_empty()
                && known_ids.contains(fact.subject)
                && (fact.object_kind == "text" || known_ids.contains(fact.object_value))
        });
        let valid_affordances = definition
            .affordances
            .iter()
            .all(|affordance| known_ids.contains(affordance.target_id));
        let mut refs = BTreeSet::new();
        let unique_rules = self
            .open_pack()
            .rules
            .iter()
            .all(|rule| refs.insert(rule.rule_ref.as_str()));
        let valid_owner_rules = definition.objects.iter().all(|object| {
            object.initial_owner.is_none_or(|_| {
                let prefix = format!("owner:{}:", object.id);
                refs.iter()
                    .filter(|reference| reference.starts_with(&prefix))
                    .count()
                    == 1
            })
        });
        let valid_fact_sources = definition
            .initial_facts
            .iter()
            .all(|fact| refs.contains(fact.source_ref));
        if self.open_pack().world_id != definition.world_id
            || !valid_actor_shape
            || !valid_location_terms
            || definition.locations.len() != definition.location_ids.len()
            || !unique_ids
            || !valid_positions
            || !valid_routes
            || !valid_object_locations
            || !valid_owners
            || !valid_profiles
            || !valid_facts
            || !valid_affordances
            || !unique_rules
            || !valid_owner_rules
            || !valid_fact_sources
        {
            return Err(Error::new("INVALID_PRODUCT_FIXTURE"));
        }
        Ok(())
    }

    pub(crate) fn check_runtime(&self, runtime: &OpenRuntime) -> Result<crate::OpenProjection> {
        let projection = runtime.projection()?;
        self.check_projection(&projection)?;
        Ok(projection)
    }

    pub(crate) fn check_projection(&self, projection: &crate::OpenProjection) -> Result<()> {
        if projection.world_id != self.world_id()
            || projection.pack_digest != self.open_pack().digest
        {
            return Err(Error::new("INVALID_PRODUCT_FIXTURE"));
        }
        Ok(())
    }
}

pub fn available_product_world_ids() -> &'static [&'static str] {
    PRODUCT_WORLD_IDS
}

pub fn fixture_for_world_id(world_id: &str) -> Result<ProductWorldFixture> {
    ProductWorldFixture::for_world_id(world_id)
}

fn build_research_pack(definition: &'static WorldDefinition) -> Result<ResearchWorldPack> {
    let mut rules = vec![scoped_rule(
        definition.seed_actor,
        definition.seed_ref,
        definition.seed_mode,
    )];
    for &(id, name, description) in definition.locations {
        rules.push(WorldRule::public(
            format!("entity:location:{id}"),
            format!("{name}。{description}"),
        ));
    }
    for &(from, to) in definition.routes {
        rules.push(WorldRule::public(
            format!("route:{from}:{to}"),
            format!("{from} 可通往 {to}。"),
        ));
    }
    for &(id, name, role, location) in definition.actors {
        rules.push(WorldRule::public(
            format!("entity:actor:{id}"),
            format!("{name}（{role}）"),
        ));
        rules.push(scoped_rule(
            id,
            format!("position:{id}:{location}"),
            "SEED/NOT_LIVE 初始位置。当前位置以持久收据为准。",
        ));
    }
    for &(actor, goal, knowledge, disposition, secret) in definition.profiles {
        for (field, text) in [
            ("product-goal", goal),
            ("private-knowledge", knowledge),
            ("disposition", disposition),
        ] {
            rules.push(scoped_rule(actor, format!("private:{actor}:{field}"), text));
        }
        if !secret.is_empty() {
            rules.push(scoped_rule(
                actor,
                format!("private:{actor}:secret"),
                secret,
            ));
        }
    }
    for object in definition.objects {
        if object.kind == "resource" {
            rules.push(WorldRule::public(
                format!("resource:{}", object.id),
                format!("{}；{}", object.name, object.profile),
            ));
        }
        if let Some(owner) = object.initial_owner {
            let text = object
                .owner_rule_text
                .unwrap_or("SEED/NOT_LIVE 初始登记保管；交接必须有依据。");
            rules.push(scoped_rule(
                owner,
                format!("owner:{}:{}", object.id, owner),
                text,
            ));
        }
    }
    for object_id in definition.entity_rule_ids {
        if let Some(object) = definition
            .objects
            .iter()
            .find(|object| object.id == *object_id)
            && let Some(text) = object.entity_rule_text
        {
            append_scoped_rule(
                &mut rules,
                Some(definition.seed_actor),
                format!("entity:{}:{}", object.kind, object.id),
                text,
            );
        }
    }
    for environment in definition.environments {
        rules.push(WorldRule::public(
            format!("environment:{}", environment.id),
            format!(
                "{}：{} 初始状态为“{}”。{}",
                environment.name,
                environment.description,
                environment.initial_state,
                environment.change_rule
            ),
        ));
    }
    for conflict in definition.conflicts {
        rules.push(WorldRule::public(
            format!("conflict:{}", conflict.id),
            format!(
                "{}：{} 参与方：{}；赌注：{}。",
                conflict.title, conflict.description, conflict.sides, conflict.stakes
            ),
        ));
    }
    for semantic_rule in definition.semantic_rules {
        rules.push(WorldRule::public(
            format!("semantic:{}", semantic_rule.id),
            semantic_rule.text,
        ));
    }
    for rule in definition.additional_rules {
        append_scoped_rule(&mut rules, rule.owner, rule.rule_ref, rule.text);
    }
    for &(target_id, affordance_id) in definition.affordance_rule_order {
        if let Some(affordance) = definition.affordances.iter().find(|affordance| {
            affordance.target_id == target_id && affordance.affordance_id == affordance_id
        }) {
            append_scoped_rule(
                &mut rules,
                affordance.owner,
                format!("affordance:{target_id}:{affordance_id}"),
                affordance.text,
            );
        }
    }
    let pack = WorldPackSnapshot::new(definition.world_id, definition.revision, rules)?;
    Ok(ResearchWorldPack::from_pack(
        pack,
        definition.npc_ids.iter().copied(),
        definition.location_ids.iter().copied(),
    ))
}

fn append_scoped_rule(
    rules: &mut Vec<WorldRule>,
    owner: Option<&str>,
    rule_ref: impl Into<String>,
    text: &str,
) {
    let rule = match owner {
        Some(owner) => scoped_rule(owner, rule_ref, text),
        None => WorldRule::public(rule_ref, text),
    };
    rules.push(rule);
}

fn scoped_rule(owner: &str, rule_ref: impl Into<String>, text: &str) -> WorldRule {
    WorldRule {
        rule_ref: rule_ref.into(),
        text: text.into(),
        access_scope: format!("private:{owner}"),
        formal_constraint: None,
    }
}

pub(crate) fn is_product_actor(id: &str) -> bool {
    id == "player" || PRODUCT_NPC_IDS.contains(&id)
}

/// The profile is private actor material.  Callers must already be operating
/// under the matching actor context; the product entry point never includes a
/// different NPC's profile in another actor's decision request.
pub(crate) fn npc_profile(actor_id: &str) -> Option<Value> {
    profile_for_definition(&ARCHIVE_DEFINITION, actor_id)
}

pub(crate) fn public_material() -> Value {
    public_material_for(&ARCHIVE_DEFINITION)
}

pub fn is_product_seed_event(event: &OpenAcceptedEvent) -> bool {
    event.world_id == ARCHIVE_DEFINITION.world_id
        && event
            .normalized_changes
            .iter()
            .any(|change| change.op_key.starts_with("product-seed-"))
}

fn profile_for_definition(definition: &WorldDefinition, actor_id: &str) -> Option<Value> {
    definition
        .profiles
        .iter()
        .find(|(id, _, _, _, _)| *id == actor_id)
        .map(|(_, goal, knowledge, disposition, _)| {
            json!({
                "initial_goal": goal,
                "initial_knowledge": knowledge,
                "disposition": disposition,
            })
        })
}

fn public_material_for(definition: &WorldDefinition) -> Value {
    let locations: Vec<Value> = definition
        .locations
        .iter()
        .map(|(id, name, description)| json!({"id": id, "name": name, "description": description}))
        .collect();
    let actors: Vec<Value> = definition
        .actors
        .iter()
        .map(|(id, name, role, _)| json!({"id": id, "name": name, "role": role}))
        .collect();
    let routes: Vec<Value> = definition
        .routes
        .iter()
        .map(|(from, to)| json!({"from": from, "to": to}))
        .collect();
    let objects: Vec<Value> = definition
        .objects
        .iter()
        .map(|object| json!({"id": object.id, "kind": object.kind, "name": object.name}))
        .collect();
    let affordances: Vec<Value> = definition
        .affordances
        .iter()
        .map(|affordance| {
            json!({
                "target_id": affordance.target_id,
                "affordance_id": affordance.affordance_id,
            })
        })
        .collect();
    let mut material = json!({
        "locations": locations,
        "actors": actors,
        "routes": routes,
        "objects": objects,
        "affordances": affordances,
    });
    if definition.extended_material {
        material["world_id"] = json!(definition.world_id);
        material["resources"] = json!(
            definition
                .objects
                .iter()
                .filter(|object| object.kind == "resource")
                .map(|object| {
                    json!({
                        "id": object.id,
                        "name": object.name,
                        "description": object.profile,
                        "location": object.location,
                        "mutable": true,
                    })
                })
                .collect::<Vec<_>>()
        );
        material["environment"] = json!(
            definition
                .environments
                .iter()
                .map(|environment| {
                    json!({
                        "id": environment.id,
                        "name": environment.name,
                        "description": environment.description,
                        "initial_state": environment.initial_state,
                        "change_rule": environment.change_rule,
                        "mutable": true,
                    })
                })
                .collect::<Vec<_>>()
        );
        material["conflicts"] = json!(
            definition
                .conflicts
                .iter()
                .map(|conflict| {
                    json!({
                        "id": conflict.id,
                        "title": conflict.title,
                        "description": conflict.description,
                        "sides": conflict.sides,
                        "stakes": conflict.stakes,
                    })
                })
                .collect::<Vec<_>>()
        );
        material["semantic_rules"] = json!(
            definition
                .semantic_rules
                .iter()
                .map(|rule| json!({"id": rule.id, "text": rule.text}))
                .collect::<Vec<_>>()
        );
    }
    material
}

fn entity(id: &str, kind: &str, profile: &str, source_ref: &str) -> Value {
    json!({
        "op_key": format!("product-seed-entity-{id}"), "op": "entity_create",
        "source_refs": [source_ref], "local_ref": local_ref(id),
        "semantic_kind": kind, "label": id, "profile_text": profile,
    })
}

fn local_ref(id: &str) -> String {
    format!("{}{}", '$', id.replace('-', "_"))
}

fn fact_existing(
    key: &str,
    source: &str,
    subject: &str,
    predicate: &str,
    object_kind: &str,
    value: &str,
    seed_mode: &str,
) -> Value {
    json!({
        "op_key": format!("product-seed-{key}"), "op": "fact_assert",
        "source_refs": [source], "subject_ref": subject, "predicate": predicate,
        "object": {"kind": object_kind, "value": value}, "qualifiers": {"provenance": seed_mode},
    })
}

fn fact_value(
    key: &str,
    source: &str,
    subject: &str,
    predicate: &str,
    object_kind: &str,
    value: &str,
    seed_mode: &str,
) -> Value {
    let object_value = if object_kind == "ref" {
        local_ref(value)
    } else {
        value.to_owned()
    };
    json!({
        "op_key": format!("product-seed-{key}"), "op": "fact_assert",
        "source_refs": [source], "subject_ref": subject, "predicate": predicate,
        "object": {"kind": object_kind, "value": object_value}, "qualifiers": {"provenance": seed_mode},
    })
}

fn world_changes(fixture: &ProductWorldFixture) -> Vec<Value> {
    let definition = fixture.definition;
    let mut changes = Vec::new();
    for &(id, name, description) in definition.locations {
        changes.push(entity(
            id,
            "location",
            &format!("{name}。{description}"),
            definition.seed_ref,
        ));
    }
    for &(id, name, role, _) in definition.actors {
        changes.push(entity(
            id,
            "actor",
            &format!("{name}（{role}）"),
            definition.seed_ref,
        ));
        changes.push(json!({
            "op_key": format!("product-seed-activate-{id}"), "op": "actor_activate",
            "source_refs": [definition.seed_ref], "actor_ref": local_ref(id),
            "mind_seed_receipt_refs": [], "activation_reason": definition.seed_mode,
        }));
    }
    for object in definition.objects {
        changes.push(entity(
            object.id,
            object.kind,
            object.seed_profile,
            definition.seed_ref,
        ));
    }
    for environment in definition.environments {
        changes.push(entity(
            environment.id,
            "environment",
            &format!("{}。{}", environment.name, environment.description),
            definition.seed_ref,
        ));
    }
    for initial_fact in definition.initial_facts {
        changes.push(fact_value(
            initial_fact.key,
            initial_fact.source_ref,
            &local_ref(initial_fact.subject),
            initial_fact.predicate,
            initial_fact.object_kind,
            initial_fact.object_value,
            definition.seed_mode,
        ));
    }
    changes
}

/// Initialize a fresh runtime or continue its committed seed prefix before play.
pub fn seed_open_runtime(
    runtime: &mut OpenRuntime,
    fixture: &ProductWorldFixture,
) -> Result<ProductSeedSummary> {
    fixture.validate()?;
    let projection = fixture.check_runtime(runtime)?;
    let definition = fixture.definition;
    let mut batches = vec![(
        definition.seed_actor,
        definition.seed_ref.to_owned(),
        world_changes(fixture),
    )];
    for &(actor, _, _, location) in definition.actors {
        let source = format!("position:{actor}:{location}");
        let mut changes = vec![fact_existing(
            &format!("position-{actor}"),
            &source,
            actor,
            "position_changed",
            "ref",
            location,
            definition.seed_mode,
        )];
        for object in definition
            .objects
            .iter()
            .filter(|object| object.initial_owner == Some(actor))
        {
            let owner = object.initial_owner.expect("filtered owner");
            changes.push(fact_existing(
                &format!("owner-{}", object.id),
                &format!("owner:{}:{}", object.id, owner),
                object.id,
                "ownership_transferred",
                "ref",
                owner,
                definition.seed_mode,
            ));
        }
        batches.push((actor, source, changes));
    }
    let persisted = runtime.events()?;
    if projection.seq != persisted.len() as u64
        || persisted.len() > batches.len()
        || persisted
            .iter()
            .zip(&batches)
            .any(|(event, (actor, source, changes))| {
                event.actor_ref_or_none.as_deref() != Some(*actor)
                    || !event.source_refs.contains(source)
                    || !changes.iter().all(|change| {
                        event
                            .normalized_changes
                            .iter()
                            .any(|existing| change["op_key"] == existing.op_key)
                    })
            })
    {
        return Err(Error::new("INVALID_PRODUCT_SEED_PREFIX"));
    }
    let mut event_ids: Vec<String> = persisted
        .iter()
        .map(|event| event.event_id.clone())
        .collect();
    for (actor, source, changes) in batches.into_iter().skip(persisted.len()) {
        event_ids.push(commit_seed_batch(
            runtime,
            actor,
            &source,
            changes,
            definition.seed_mode,
        )?);
    }
    Ok(ProductSeedSummary {
        mode: definition.seed_mode,
        world_id: projection.world_id,
        branch_id: projection.branch_id,
        event_ids,
        model_events: 0,
        unsupported: PRODUCT_UNSUPPORTED,
    })
}

fn commit_seed_batch(
    runtime: &mut OpenRuntime,
    actor: &str,
    source: &str,
    changes: Vec<Value>,
    seed_mode: &str,
) -> Result<String> {
    let intent = ActionIntent::with_id(
        format!("product-seed-{actor}"),
        vec![ActionStep {
            step_id: "seed-wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        }],
    )?;
    let auth = if actor == "player" {
        AuthContext::Player
    } else {
        AuthContext::Npc(actor.into())
    };
    let queued = runtime.submit_text(auth, seed_mode)?;
    let mut evidence = BTreeSet::from([source]);
    evidence.extend(
        changes
            .iter()
            .filter_map(|change| change["source_refs"][0].as_str()),
    );
    let raw = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0", "job_ref": queued.job_id,
        "candidate_id": format!("product-seed-{actor}"), "candidate_kind": "actor_outcome",
        "disposition": "propose", "reasoning_summary": seed_mode,
        "evidence_refs": evidence, "unknowns": [], "changes": changes,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    OpenProposal::parse(&raw)?;
    let committed = runtime.mock_return_with_trusted_action_intent(
        &queued.job_id,
        &raw,
        intent,
        ResearchCommitRequest {
            record_id: format!("product-seed-record-{actor}"),
            scheduler_key: format!("product-seed-scheduler-{actor}"),
            actor_id: actor.into(),
            mind_update: None,
        },
    )?;
    match (committed.status, committed.event) {
        (OpenSubmissionStatus::Accepted, Some(event)) => Ok(event.event_id),
        _ => Err(Error::new("PRODUCT_SEED_NOT_ACCEPTED")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_id_selects_a_distinct_snowbound_inn_fixture() {
        let archive = ProductWorldFixture::new().unwrap();
        let inn = ProductWorldFixture::for_world_id(MOUNTAIN_INN_WORLD_ID).unwrap();

        assert_eq!(archive.world_id(), PRODUCT_WORLD_ID);
        assert_eq!(inn.world_id(), MOUNTAIN_INN_WORLD_ID);
        assert_ne!(archive.open_pack().digest, inn.open_pack().digest);
        assert!(available_product_world_ids().contains(&MOUNTAIN_INN_WORLD_ID));
        assert_eq!(
            fixture_for_world_id(MOUNTAIN_INN_WORLD_ID)
                .unwrap()
                .world_id(),
            MOUNTAIN_INN_WORLD_ID
        );

        let material = inn.public_material();
        assert!(
            material["actors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|actor| actor["name"] == "裴照" && actor["role"] == "旅店掌柜")
        );
        assert!(material["resources"].as_array().unwrap().len() >= 4);
        assert!(material["environment"].as_array().unwrap().len() >= 3);
        assert!(material["conflicts"].as_array().unwrap().len() >= 2);
        assert!(material["semantic_rules"].as_array().unwrap().len() >= 3);
        assert!(inn.open_pack().rules.iter().any(
            |rule| rule.rule_ref.starts_with("private:") && rule.rule_ref.ends_with(":secret")
        ));
        assert!(
            inn.open_pack()
                .rules
                .iter()
                .any(|rule| rule.rule_ref.starts_with("conflict:"))
        );
    }

    #[test]
    fn every_registered_fixture_passes_data_validation() {
        for world_id in available_product_world_ids() {
            let fixture = ProductWorldFixture::for_world_id(world_id).unwrap();
            fixture.validate().unwrap();
            assert_eq!(fixture.research_pack().npc_ids.len(), 5);
            assert_eq!(fixture.research_pack().location_ids.len(), 3);
        }

        let error = match ProductWorldFixture::for_world_id("missing-product-world") {
            Ok(_) => panic!("unknown world id unexpectedly selected a fixture"),
            Err(error) => error,
        };
        assert_eq!(error.code(), "UNKNOWN_PRODUCT_WORLD");
    }

    #[test]
    fn snowbound_fixture_seeds_and_reads_through_the_generic_product_view() {
        let fixture = ProductWorldFixture::for_world_id(MOUNTAIN_INN_WORLD_ID).unwrap();
        let mut runtime =
            OpenRuntime::new_in_memory_with_branch(fixture.open_pack().clone(), "branch-snowbound")
                .unwrap();

        let summary = seed_open_runtime(&mut runtime, &fixture).unwrap();
        assert_eq!(summary.world_id, MOUNTAIN_INN_WORLD_ID);
        assert_eq!(runtime.events().unwrap().len(), 7);

        let projection = runtime.projection().unwrap();
        assert!(projection.current_facts.values().any(|fact| {
            fact.predicate == "environment_state" && fact.object.value == "暴雪仍在增强"
        }));
        assert!(projection.current_facts.values().any(|fact| {
            fact.predicate == "ownership_transferred" && fact.subject_ref == "coal-sack"
        }));

        let player = crate::product_view::read_product_player(&runtime, &fixture).unwrap();
        assert_eq!(player.location_id.as_deref(), Some("loc-inn"));
        assert!(
            player
                .reachable_location_ids
                .contains(&"loc-snowpass".to_owned())
        );
        assert!(player.public_material["environment"].is_array());
    }
}
