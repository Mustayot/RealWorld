//! Archive fixture content and player vocabulary.

use super::{
    AdditionalRuleSpec, AffordanceSpec, InitialFactSpec, InteractionShortcut, ObjectSpec,
    PRODUCT_SEED_MODE, PlayerVocabularySpec, SEED_ACTOR, WorldDefinition,
};

pub const PRODUCT_WORLD_ID: &str = "product-demo-archive-v1";
pub const ARCHIVE_WORLD_ID: &str = PRODUCT_WORLD_ID;
pub const PRODUCT_NPC_IDS: [&str; 5] = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"];
pub const PRODUCT_LOCATION_IDS: [&str; 3] = ["loc-commons", "loc-mirror", "loc-archive"];
pub const ARCHIVE_KEY_ID: &str = "archive-key";
pub(crate) const ARCHIVE_PAPER_ID: &str = "note-paper";
pub(crate) const ARCHIVE_PAPER_INSPECTION: &str = "inspect_note";
pub const ARCHIVE_CABINET_ID: &str = "archive-cabinet";
pub const SEALED_RECORD_ID: &str = "sealed-record";
pub const ARCHIVE_UNLOCK_AFFORDANCE: &str = "use_lawful_key_on_established_lock";

const SEED_REF: &str = "product:archive:SEED/NOT_LIVE";
const LOCATIONS: [(&str, &str, &str); 3] = [
    ("loc-commons", "门厅", "旧图书馆入口，访客可在此询问。"),
    ("loc-mirror", "阅览室", "档案查阅申请在此登记。"),
    ("loc-archive", "档案室", "存放封存档案。"),
];
const ROUTES: [(&str, &str); 4] = [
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
        id: ARCHIVE_PAPER_ID,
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

pub(super) static DEFINITION: WorldDefinition = WorldDefinition {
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
    environments: &[],
    conflicts: &[],
    semantic_rules: &[],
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
                target_id: ARCHIVE_PAPER_ID,
                affordance_id: ARCHIVE_PAPER_INSPECTION,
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
