//! Snowbound mountain inn fixture content and player vocabulary.

use super::{
    AffordanceSpec, ConflictSpec, EnvironmentSpec, InitialFactSpec, ObjectSpec, PRODUCT_SEED_MODE,
    PlayerVocabularySpec, SEED_ACTOR, SemanticRuleSpec, WorldDefinition,
};

pub const MOUNTAIN_INN_WORLD_ID: &str = "product-demo-snowbound-mountain-inn-v1";
pub const SNOWBOUND_INN_WORLD_ID: &str = MOUNTAIN_INN_WORLD_ID;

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

pub(super) static DEFINITION: WorldDefinition = WorldDefinition {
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
    additional_rules: &[],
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
