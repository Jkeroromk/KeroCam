//! Teamfight Tactics helper: no recording, only data.
//!
//! - Static data (champions, traits, items and their recipes, augments) from
//!   CommunityDragon's TFT export, trimmed to the current set and cached.
//! - The player's own recent matches from Riot's TFT match API (post-game review).
//! - Comps, items per champion and augment stats computed from recent
//!   Challenger matches through the same API.
//!
//! Riot's TFT policy allows static, pre-game recommendations and post-game
//! review; nothing here reads the live game or looks at opponents in it.

use crate::i18n::tr;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

const CDRAGON: &str = "https://raw.communitydragon.org/latest";
/// static data older than this is fetched again (falls back to the old copy offline)
const STATIC_MAX_AGE: Duration = Duration::from_secs(12 * 3600);
/// ranked TFT
const RANKED_QUEUE: i64 = 1100;

/// The ten base components, in the order the recipe table shows them.
pub const COMPONENTS: [&str; 10] = [
    "TFT_Item_BFSword",
    "TFT_Item_RecurveBow",
    "TFT_Item_NeedlesslyLargeRod",
    "TFT_Item_TearOfTheGoddess",
    "TFT_Item_ChainVest",
    "TFT_Item_NegatronCloak",
    "TFT_Item_GiantsBelt",
    "TFT_Item_SparringGloves",
    "TFT_Item_Spatula",
    "TFT_Item_FryingPan",
];

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn i(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0) as i64
}
fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(|x| x.as_array()).map(|a| a.as_slice()).unwrap_or(&[])
}

/// CommunityDragon asset path ("ASSETS/UX/.../x.tex") -> PNG url.
pub fn icon_url(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let mut p = path.to_lowercase();
    for ext in [".tex", ".dds"] {
        if let Some(stem) = p.strip_suffix(ext) {
            p = format!("{stem}.png");
        }
    }
    format!("{CDRAGON}/game/{}", p.trim_start_matches('/'))
}

fn re(cell: &'static std::sync::OnceLock<regex::Regex>, pat: &str) -> &'static regex::Regex {
    cell.get_or_init(|| regex::Regex::new(pat).unwrap())
}

/// Strip CommunityDragon's markup (<b>, %i:scaleAD%) to readable text and put
/// known numbers in for @Var@ (or @Var*100@) placeholders; unknown ones become "?".
pub fn clean_desc(d: &str, vars: &HashMap<String, String>) -> String {
    static TAG: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static ICON: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static VAR: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static WS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let out = re(&TAG, r"<[^>]*>").replace_all(d, " ");
    let out = re(&ICON, r"%i:[A-Za-z]+%").replace_all(&out, "");
    let out = re(&VAR, r"@([A-Za-z0-9_.{}]+)(\*100)?@").replace_all(&out, |c: &regex::Captures| {
        let k = c[1].to_lowercase();
        let pct = c.get(2).is_some();
        match vars.get(&k) {
            Some(v) if pct => v
                .split('/')
                .map(|x| x.parse::<f64>().map(|f| fmt_num(f * 100.0)).unwrap_or_else(|_| x.to_string()))
                .collect::<Vec<_>>()
                .join("/"),
            Some(v) => v.clone(),
            None => "?".into(),
        }
    });
    re(&WS, r"\s+").replace_all(out.trim(), " ").replace(" .", ".").replace(" ,", ",")
}

fn fmt_num(f: f64) -> String {
    let r = (f * 100.0).round() / 100.0;
    if (r - r.round()).abs() < 1e-9 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r}")
    }
}

/// An item's effects ({"AD": 0.1}) as placeholder values.
fn item_vars(it: &Value) -> HashMap<String, String> {
    it.get("effects")
        .and_then(|e| e.as_object())
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_f64().map(|f| (k.to_lowercase(), fmt_num(f))))
                .collect()
        })
        .unwrap_or_default()
}

/// An ability's variables ({name, value: [star0, star1, star2, star3, ...]}) as "1★/2★/3★".
fn ability_vars(ab: &Value) -> HashMap<String, String> {
    arr(ab, "variables")
        .iter()
        .filter_map(|v| {
            let vals: Vec<f64> = arr(v, "value").iter().filter_map(|x| x.as_f64()).collect();
            if vals.is_empty() {
                return None;
            }
            let stars: Vec<f64> = if vals.len() >= 4 { vals[1..4].to_vec() } else { vals.clone() };
            let text = if stars.iter().all(|x| (x - stars[0]).abs() < 1e-9) {
                fmt_num(stars[0])
            } else {
                stars.iter().map(|x| fmt_num(*x)).collect::<Vec<_>>().join("/")
            };
            Some((s(v, "name").to_lowercase(), text))
        })
        .collect()
}

/// The set the export calls current: the highest numbered "TFTSet<N>" entry.
fn current_set(raw: &Value) -> Option<&Value> {
    let sets = arr(raw, "setData");
    let plain = regex::Regex::new(r"^TFTSet\d+$").unwrap();
    sets.iter()
        .filter(|x| plain.is_match(&s(x, "mutator")))
        .max_by_key(|x| i(x, "number"))
        .or_else(|| sets.iter().max_by_key(|x| i(x, "number")))
}

/// Trim CommunityDragon's full TFT export (every set, tens of MB) to what the
/// page shows for the current set.
pub fn extract(raw: &Value) -> Result<Value, String> {
    let set = current_set(raw).ok_or_else(|| tr("TFT 数据里没有赛季信息", "No set in the TFT data"))?;
    let number = i(set, "number");
    let prefix = format!("TFT{number}_");

    // traits: by display name too, since champions list their traits by name
    let mut trait_by_name: HashMap<String, String> = HashMap::new();
    let mut traits = Vec::new();
    for t in arr(set, "traits") {
        let id = s(t, "apiName");
        let name = s(t, "name");
        if id.is_empty() || name.is_empty() {
            continue;
        }
        trait_by_name.insert(name.clone(), id.clone());
        let breakpoints: Vec<Value> = arr(t, "effects")
            .iter()
            .map(|e| json!({ "min": i(e, "minUnits"), "max": i(e, "maxUnits"), "style": i(e, "style") }))
            .collect();
        traits.push(json!({
            "id": id,
            "name": name,
            "desc": clean_desc(&s(t, "desc"), &HashMap::new()),
            "icon": icon_url(&s(t, "icon")),
            "breakpoints": breakpoints,
        }));
    }

    let mut champions = Vec::new();
    for c in arr(set, "champions") {
        let id = s(c, "apiName");
        let cost = i(c, "cost");
        let ctraits: Vec<String> = arr(c, "traits")
            .iter()
            .filter_map(|x| x.as_str())
            .map(|n| trait_by_name.get(n).cloned().unwrap_or_else(|| n.to_string()))
            .collect();
        // summons, dummies and carousel-only units have no traits or odd costs
        if !id.starts_with(&prefix) || ctraits.is_empty() || !(1..=6).contains(&cost) {
            continue;
        }
        let icon = ["tileIcon", "squareIcon", "icon"]
            .iter()
            .map(|k| s(c, k))
            .find(|x| !x.is_empty())
            .unwrap_or_default();
        let ability = c.get("ability").cloned().unwrap_or(Value::Null);
        champions.push(json!({
            "id": id,
            "name": s(c, "name"),
            "cost": cost,
            "traits": ctraits,
            "icon": icon_url(&icon),
            "ability": { "name": s(&ability, "name"), "desc": clean_desc(&s(&ability, "desc"), &ability_vars(&ability)) },
        }));
    }
    champions.sort_by(|a, b| {
        (i(a, "cost"), s(a, "name")).cmp(&(i(b, "cost"), s(b, "name")))
    });

    // items: every name (match history shows old ones too), plus the recipe table
    let comp_set: HashSet<&str> = COMPONENTS.iter().copied().collect();
    let mut names = Map::new();
    let mut augments = Map::new();
    // recipe pair -> best candidate (current set's emblems win over generic ones)
    let mut recipes: BTreeMap<(String, String), (u8, Value)> = BTreeMap::new();
    for it in arr(raw, "items") {
        let id = s(it, "apiName");
        let name = s(it, "name");
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let entry = json!({ "name": name, "icon": icon_url(&s(it, "icon")), "desc": clean_desc(&s(it, "desc"), &item_vars(it)) });
        if it.get("isAugment").and_then(|x| x.as_bool()).unwrap_or(false) || id.contains("_Augment_") {
            augments.insert(id, entry);
            continue;
        }
        names.insert(id.clone(), entry.clone());
        let from: Vec<String> = arr(it, "composition").iter().filter_map(|x| x.as_str().map(String::from)).collect();
        if from.len() != 2 || !from.iter().all(|f| comp_set.contains(f.as_str())) {
            continue;
        }
        let rank = if id.starts_with(&prefix) {
            3
        } else if id.starts_with("TFT_Item_") && !id.contains("Debug") && !id.contains("Deprecated") {
            2
        } else {
            continue;
        };
        let mut key = (from[0].clone(), from[1].clone());
        if key.0 > key.1 {
            key = (key.1, key.0);
        }
        let mut e = entry;
        e["id"] = json!(id);
        e["from"] = json!(from);
        if recipes.get(&key).map(|(r, _)| rank > *r).unwrap_or(true) {
            recipes.insert(key, (rank, e));
        }
    }
    let components: Vec<Value> = COMPONENTS
        .iter()
        .map(|c| {
            let n = names.get(*c).cloned().unwrap_or_else(|| json!({ "name": c, "icon": "" }));
            json!({ "id": c, "name": n["name"], "icon": n["icon"], "desc": n["desc"] })
        })
        .collect();

    Ok(json!({
        "set": { "number": number, "name": s(set, "name") },
        "champions": champions,
        "traits": traits,
        "components": components,
        "recipes": recipes.into_values().map(|(_, v)| v).collect::<Vec<_>>(),
        "items": names,
        "augments": augments,
    }))
}

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap_or_else(|_| reqwest::blocking::Client::new())
}

fn fresh(p: &Path, max_age: Duration) -> bool {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map(|age| age < max_age)
        .unwrap_or(false)
}

fn read_json(p: &Path) -> Option<Value> {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

fn write_json(p: &Path, v: &Value) {
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = p.with_extension("tmp");
    if std::fs::write(&tmp, serde_json::to_vec(v).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, p);
    }
}

/// Static data in "zh" or "en", from the cache when it's recent.
pub fn static_data(cache: &Path, en: bool, force: bool) -> Result<Value, String> {
    let file = cache.join(if en { "static_en.json" } else { "static_zh.json" });
    if !force && fresh(&file, STATIC_MAX_AGE) {
        if let Some(v) = read_json(&file) {
            return Ok(v);
        }
    }
    let url = format!("{CDRAGON}/cdragon/tft/{}.json", if en { "en_us" } else { "zh_cn" });
    let got = client()
        .get(&url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| tr(format!("下载云顶数据失败：{e}"), format!("Couldn't download TFT data: {e}")))
        .and_then(|r| {
            r.json::<Value>()
                .map_err(|e| tr(format!("云顶数据读不了：{e}"), format!("Couldn't read TFT data: {e}")))
        })
        .and_then(|raw| extract(&raw));
    match got {
        Ok(v) => {
            write_json(&file, &v);
            Ok(v)
        }
        // offline: the old copy is better than nothing
        Err(e) => read_json(&file).ok_or(e),
    }
}

// ---------------------------------------------------------------------------
// Riot API

/// Platform (na1, euw1, kr…) -> the regional host for account-v1.
pub fn account_region(platform: &str) -> &'static str {
    match platform {
        "na1" | "br1" | "la1" | "la2" | "oc1" => "americas",
        "kr" | "jp1" | "sg2" | "tw2" | "vn2" | "ph2" | "th2" => "asia",
        _ => "europe",
    }
}

/// Platform -> the regional host for tft-match-v1.
pub fn match_region(platform: &str) -> &'static str {
    match platform {
        "na1" | "br1" | "la1" | "la2" => "americas",
        "kr" | "jp1" => "asia",
        "oc1" | "sg2" | "tw2" | "vn2" | "ph2" | "th2" => "sea",
        _ => "europe",
    }
}

pub struct Riot {
    key: String,
    platform: String,
    client: reqwest::blocking::Client,
    /// request times, to stay under a development key's 20 / s and 100 / 2 min
    sent: VecDeque<Instant>,
}

impl Riot {
    pub fn new(key: &str, platform: &str) -> Self {
        let p = platform.trim().to_lowercase();
        Self {
            key: clean_key(key),
            platform: if p.is_empty() { "na1".into() } else { p },
            client: client(),
            sent: VecDeque::new(),
        }
    }

    fn pace(&mut self) {
        loop {
            let now = Instant::now();
            while self.sent.front().map(|t| now.duration_since(*t) > Duration::from_secs(121)).unwrap_or(false) {
                self.sent.pop_front();
            }
            let last_sec = self.sent.iter().filter(|t| now.duration_since(**t) < Duration::from_secs(1)).count();
            if self.sent.len() < 95 && last_sec < 18 {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        self.sent.push_back(Instant::now());
    }

    fn get(&mut self, url: &str) -> Result<Value, String> {
        for _ in 0..4 {
            self.pace();
            let resp = self
                .client
                .get(url)
                .header("X-Riot-Token", &self.key)
                .send()
                .map_err(|e| tr(format!("网络错误：{e}"), format!("Network error: {e}")))?;
            let status = resp.status().as_u16();
            match status {
                200 => {
                    return resp
                        .json::<Value>()
                        .map_err(|e| tr(format!("解析失败：{e}"), format!("Couldn't read the response: {e}")))
                }
                429 => {
                    let wait = resp
                        .headers()
                        .get("Retry-After")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(10)
                        .min(130);
                    std::thread::sleep(Duration::from_secs(wait));
                }
                401 | 403 | 404 => {
                    let body: Value = resp.json().unwrap_or(Value::Null);
                    let said = body.pointer("/status/message").and_then(|m| m.as_str()).unwrap_or("").to_string();
                    return Err(refusal(url, status, &said));
                }
                503 | 500 | 502 | 504 => std::thread::sleep(Duration::from_secs(3)),
                s => return Err(tr(format!("Riot API 返回 {s}"), format!("Riot API returned {s}"))),
            }
        }
        Err(tr("Riot API 一直繁忙，稍后再试", "Riot API kept refusing; try again later"))
    }

    /// "Name#TAG" -> puuid
    pub fn puuid(&mut self, riot_id: &str) -> Result<String, String> {
        let riot_id = riot_id.trim().replace('＃', "#");
        let (name, tag) = riot_id
            .rsplit_once('#')
            .filter(|(n, t)| !n.trim().is_empty() && !t.trim().is_empty())
            .ok_or_else(|| tr("Riot ID 要写成 名字#标签，比如 Jason#NA1", "Write the Riot ID as name#tag, e.g. Jason#NA1"))?;
        let url = format!(
            "https://{}.api.riotgames.com/riot/account/v1/accounts/by-riot-id/{}/{}",
            account_region(&self.platform),
            enc(name.trim()),
            enc(tag.trim())
        );
        let v = self.get(&url)?;
        let p = s(&v, "puuid");
        if p.is_empty() {
            return Err(tr("没拿到这个账号", "Account not found"));
        }
        Ok(p)
    }

    pub fn match_ids(&mut self, puuid: &str, count: u32) -> Result<Vec<String>, String> {
        let url = format!(
            "https://{}.api.riotgames.com/tft/match/v1/matches/by-puuid/{}/ids?count={count}",
            match_region(&self.platform),
            puuid
        );
        let v = self.get(&url)?;
        Ok(v.as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default())
    }

    /// A match, kept on disk once read (finished matches never change).
    pub fn match_cached(&mut self, dir: &Path, id: &str) -> Result<Value, String> {
        let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        let file = dir.join(format!("{safe}.json"));
        if let Some(v) = read_json(&file) {
            return Ok(v);
        }
        let url = format!("https://{}.api.riotgames.com/tft/match/v1/matches/{id}", match_region(&self.platform));
        let v = self.get(&url)?;
        write_json(&file, &v);
        Ok(v)
    }

    /// Challenger players (then Grandmaster) by LP, as puuids.
    pub fn top_players(&mut self, n: usize) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        for tier in ["challenger", "grandmaster", "master"] {
            let url = format!(
                "https://{}.api.riotgames.com/tft/league/v1/{tier}?queue=RANKED_TFT",
                self.platform
            );
            let v = self.get(&url)?;
            let mut entries: Vec<&Value> = arr(&v, "entries").iter().collect();
            entries.sort_by_key(|e| -i(e, "leaguePoints"));
            out.extend(entries.iter().map(|e| s(e, "puuid")).filter(|p| !p.is_empty()));
            if out.len() >= n {
                break;
            }
        }
        out.truncate(n);
        Ok(out)
    }
}

/// A pasted key keeps only what a key can hold: copying from a web page can
/// bring along zero-width or other invisible characters that make Riot refuse it.
pub fn clean_key(key: &str) -> String {
    key.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

/// Which request Riot refused, in words, and what to do about it.
pub fn refusal(url: &str, status: u16, said: &str) -> String {
    let (zh_what, en_what) = if url.contains("/riot/account/") {
        ("查询 Riot 账号", "looking up the Riot account")
    } else if url.contains("/tft/match/") {
        ("读取云顶对局", "reading TFT matches")
    } else if url.contains("/tft/league/") {
        ("读取云顶排行榜", "reading the TFT ladder")
    } else {
        ("请求", "the request")
    };
    let said_zh = if said.is_empty() { String::new() } else { format!("，Riot 说：{said}") };
    let said_en = if said.is_empty() { String::new() } else { format!("; Riot says: {said}") };
    match status {
        404 if url.contains("/riot/account/") => tr(
            format!("找不到这个 Riot ID（404{said_zh}）：检查名字和 # 后面的标签"),
            format!("No such Riot ID (404{said_en}): check the name and the tag after #"),
        ),
        404 => tr(format!("{zh_what}时找不到（404{said_zh}）"), format!("Not found while {en_what} (404{said_en})")),
        403 if !url.contains("/riot/account/") => tr(
            format!(
                "Key 能查到账号，但没有云顶接口的权限（{zh_what}时 403{said_zh}）。英雄联盟的 Personal / Production Key 不能读云顶，要用 developer.riotgames.com 首页的开发者 Key，或单独为云顶申请的 Key"
            ),
            format!(
                "The key can look up accounts but has no access to TFT ({en_what} returned 403{said_en}). A League personal / production key can't read TFT: use the development key on developer.riotgames.com or a key registered for TFT"
            ),
        ),
        _ => tr(
            format!(
                "{zh_what}时被拒绝（{status}{said_zh}）：Key 无效或已过期。开发者 Key 每 24 小时失效，到 developer.riotgames.com 点 REGENERATE 后重新复制整串"
            ),
            format!(
                "Refused while {en_what} ({status}{said_en}): the key is invalid or expired. Development keys expire every 24 hours: click REGENERATE at developer.riotgames.com and copy the whole key again"
            ),
        ),
    }
}

fn enc(x: &str) -> String {
    let mut o = String::new();
    for b in x.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(*b as char),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

// ---------------------------------------------------------------------------
// one player's game, as the pages show it

fn unit_view(u: &Value) -> Value {
    json!({
        "id": s(u, "character_id"),
        "tier": i(u, "tier"),
        "items": arr(u, "itemNames"),
        "rarity": i(u, "rarity"),
    })
}

/// active traits, strongest first
fn traits_view(p: &Value) -> Vec<Value> {
    let mut t: Vec<&Value> = arr(p, "traits").iter().filter(|t| i(t, "tier_current") > 0).collect();
    t.sort_by_key(|t| (-i(t, "style"), -i(t, "num_units")));
    t.iter()
        .map(|t| json!({ "id": s(t, "name"), "units": i(t, "num_units"), "style": i(t, "style") }))
        .collect()
}

/// The player's own board and result from a match.
pub fn my_game(m: &Value, puuid: &str) -> Option<Value> {
    let info = m.get("info")?;
    let p = arr(info, "participants").iter().find(|p| s(p, "puuid") == puuid)?;
    let mut units: Vec<Value> = arr(p, "units").iter().map(unit_view).collect();
    units.sort_by_key(|u| (-i(u, "rarity"), -(arr(u, "items").len() as i64)));
    Some(json!({
        "id": m.pointer("/metadata/match_id").and_then(|x| x.as_str()).unwrap_or(""),
        "at": i(info, "game_datetime"),
        "lengthS": info.get("game_length").and_then(|x| x.as_f64()).unwrap_or(0.0),
        "queue": i(info, "queue_id"),
        "set": i(info, "tft_set_number"),
        "placement": i(p, "placement"),
        "level": i(p, "level"),
        "lastRound": i(p, "last_round"),
        "round": round_label(i(p, "last_round")),
        "goldLeft": i(p, "gold_left"),
        "damage": i(p, "total_damage_to_players"),
        "eliminated": i(p, "players_eliminated"),
        "augments": arr(p, "augments"),
        "traits": traits_view(p),
        "units": units,
    }))
}

/// Round number -> "4-2" (stage 1 has 4 rounds, later stages 7).
pub fn round_label(r: i64) -> String {
    if r <= 0 {
        return "-".into();
    }
    if r <= 4 {
        return format!("1-{r}");
    }
    let r = r - 4;
    format!("{}-{}", 2 + (r - 1) / 7, 1 + (r - 1) % 7)
}

// ---------------------------------------------------------------------------
// stats from top players' matches

#[derive(Default)]
struct Tally {
    games: u32,
    place_sum: u32,
    top4: u32,
    wins: u32,
}

impl Tally {
    fn add(&mut self, place: u32) {
        self.games += 1;
        self.place_sum += place;
        if place <= 4 {
            self.top4 += 1;
        }
        if place == 1 {
            self.wins += 1;
        }
    }
    fn view(&self) -> Value {
        let g = self.games.max(1) as f64;
        json!({
            "games": self.games,
            "avg": (self.place_sum as f64 / g * 100.0).round() / 100.0,
            "top4": (self.top4 as f64 / g * 1000.0).round() / 1000.0,
            "win": (self.wins as f64 / g * 1000.0).round() / 1000.0,
        })
    }
    fn avg(&self) -> f64 {
        self.place_sum as f64 / self.games.max(1) as f64
    }
}

fn merge(a: Value, b: Value) -> Value {
    let mut a = a;
    if let (Some(ao), Some(bo)) = (a.as_object_mut(), b.as_object()) {
        for (k, v) in bo {
            ao.insert(k.clone(), v.clone());
        }
    }
    a
}

/// Comps (grouped by their two main traits), items per champion and augments,
/// from ranked matches of the newest set among `matches`.
pub fn aggregate(matches: &[Value]) -> Value {
    let ranked: Vec<&Value> = matches
        .iter()
        .filter(|m| m.pointer("/info/queue_id").and_then(|x| x.as_i64()) == Some(RANKED_QUEUE))
        .collect();
    let set = ranked.iter().filter_map(|m| m.pointer("/info/tft_set_number").and_then(|x| x.as_i64())).max();
    let ranked: Vec<&Value> = ranked
        .into_iter()
        .filter(|m| m.pointer("/info/tft_set_number").and_then(|x| x.as_i64()) == set)
        .collect();

    struct Comp {
        tally: Tally,
        traits: Vec<String>,
        units: HashMap<String, (u32, HashMap<Vec<String>, u32>)>,
    }
    let mut comps: HashMap<String, Comp> = HashMap::new();
    let mut champs: HashMap<String, (Tally, HashMap<String, Tally>, HashMap<Vec<String>, Tally>)> = HashMap::new();
    let mut augs: HashMap<String, Tally> = HashMap::new();
    let mut boards = 0u32;

    for m in &ranked {
        for p in arr(m.get("info").unwrap_or(&Value::Null), "participants") {
            let place = i(p, "placement") as u32;
            if !(1..=8).contains(&place) {
                continue;
            }
            boards += 1;
            let traits = traits_view(p);
            let main: Vec<String> = traits.iter().take(2).map(|t| s(t, "id")).collect();
            if !main.is_empty() {
                let mut key_parts = main.clone();
                key_parts.sort();
                let c = comps.entry(key_parts.join("+")).or_insert_with(|| Comp {
                    tally: Tally::default(),
                    traits: main.clone(),
                    units: HashMap::new(),
                });
                c.tally.add(place);
                let mut seen = HashSet::new();
                for u in arr(p, "units") {
                    let id = s(u, "character_id");
                    if !seen.insert(id.clone()) {
                        continue;
                    }
                    let e = c.units.entry(id).or_default();
                    e.0 += 1;
                    let items: Vec<String> = arr(u, "itemNames").iter().filter_map(|x| x.as_str().map(String::from)).collect();
                    if items.len() == 3 {
                        let mut k = items;
                        k.sort();
                        *e.1.entry(k).or_default() += 1;
                    }
                }
            }
            for u in arr(p, "units") {
                let id = s(u, "character_id");
                let items: Vec<String> = arr(u, "itemNames").iter().filter_map(|x| x.as_str().map(String::from)).collect();
                let e = champs.entry(id).or_default();
                e.0.add(place);
                for it in &items {
                    e.1.entry(it.clone()).or_default().add(place);
                }
                if items.len() == 3 {
                    let mut k = items;
                    k.sort();
                    e.2.entry(k).or_default().add(place);
                }
            }
            for a in arr(p, "augments").iter().filter_map(|x| x.as_str()) {
                augs.entry(a.to_string()).or_default().add(place);
            }
        }
    }

    // comps seen at least 3 times (or 1% of boards), best average first
    let min_comp = 3.max(boards / 100);
    let mut comp_list: Vec<(f64, Value)> = comps
        .into_values()
        .filter(|c| c.tally.games >= min_comp)
        .map(|c| {
            let g = c.tally.games;
            let mut units: Vec<(u32, Value)> = c
                .units
                .into_iter()
                .filter(|(_, (n, _))| *n * 100 >= g * 40)
                .map(|(id, (n, builds))| {
                    let build = builds
                        .into_iter()
                        .filter(|(_, k)| *k >= 2)
                        .max_by_key(|(_, k)| *k)
                        .map(|(b, _)| b)
                        .unwrap_or_default();
                    (n, json!({ "id": id, "share": (n as f64 / g as f64 * 100.0).round() / 100.0, "items": build }))
                })
                .collect();
            units.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
            let v = merge(
                json!({ "traits": c.traits, "units": units.into_iter().map(|(_, u)| u).take(10).collect::<Vec<_>>() }),
                c.tally.view(),
            );
            (c.tally.avg(), v)
        })
        .collect();
    comp_list.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut champ_list: Vec<(u32, Value)> = champs
        .into_iter()
        .map(|(id, (t, items, builds))| {
            let mut items: Vec<(String, Tally)> = items.into_iter().filter(|(_, t)| t.games >= 2).collect();
            items.sort_by_key(|(_, t)| std::cmp::Reverse(t.games));
            let items: Vec<Value> = items.into_iter().take(8).map(|(id, t)| merge(json!({ "id": id }), t.view())).collect();
            let mut builds: Vec<(Vec<String>, Tally)> = builds.into_iter().filter(|(_, t)| t.games >= 2).collect();
            builds.sort_by_key(|(_, t)| std::cmp::Reverse(t.games));
            let builds: Vec<Value> = builds.into_iter().take(3).map(|(b, t)| merge(json!({ "items": b }), t.view())).collect();
            (t.games, merge(json!({ "id": id, "items": items, "builds": builds }), t.view()))
        })
        .collect();
    champ_list.sort_by_key(|(g, _)| std::cmp::Reverse(*g));

    let mut aug_list: Vec<(f64, Value)> = augs
        .into_iter()
        .filter(|(_, t)| t.games >= 3)
        .map(|(id, t)| (t.avg(), merge(json!({ "id": id }), t.view())))
        .collect();
    aug_list.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    json!({
        "set": set,
        "matches": ranked.len(),
        "boards": boards,
        "comps": comp_list.into_iter().map(|(_, v)| v).take(30).collect::<Vec<_>>(),
        "champions": champ_list.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "augments": aug_list.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------------------
// entry points for the commands

pub fn matches_dir(cache: &Path) -> PathBuf {
    cache.join("matches")
}

/// The player's recent games (newest first) and the puuid they belong to.
pub fn history(cache: &Path, key: &str, platform: &str, riot_id: &str, count: u32) -> Result<Value, String> {
    let mut api = Riot::new(key, platform);
    let puuid = api.puuid(riot_id)?;
    let ids = api.match_ids(&puuid, count)?;
    let dir = matches_dir(cache);
    let mut games = Vec::new();
    for id in ids {
        if let Ok(m) = api.match_cached(&dir, &id) {
            if let Some(g) = my_game(&m, &puuid) {
                games.push(g);
            }
        }
    }
    Ok(json!({ "puuid": puuid, "games": games }))
}

static META_BUSY: AtomicBool = AtomicBool::new(false);

pub fn meta_file(cache: &Path) -> PathBuf {
    cache.join("meta.json")
}

/// Stats from the newest matches of the top `players` on the server. Calls
/// `progress(done, total)` while it reads matches. One run at a time.
pub fn refresh_meta(
    cache: &Path,
    key: &str,
    platform: &str,
    players: usize,
    per_player: u32,
    progress: impl Fn(usize, usize),
) -> Result<Value, String> {
    if META_BUSY.swap(true, Ordering::SeqCst) {
        return Err(tr("已经在更新了", "Already updating"));
    }
    let r = (|| {
        let mut api = Riot::new(key, platform);
        let top = api.top_players(players)?;
        let mut ids: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for (n, p) in top.iter().enumerate() {
            progress(n, top.len() * 2);
            for id in api.match_ids(p, per_player).unwrap_or_default() {
                if seen.insert(id.clone()) {
                    ids.push(id);
                }
            }
        }
        let dir = matches_dir(cache);
        let mut matches = Vec::new();
        for (n, id) in ids.iter().enumerate() {
            progress(top.len() + n * top.len() / ids.len().max(1), top.len() * 2);
            if let Ok(m) = api.match_cached(&dir, id) {
                matches.push(m);
            }
        }
        if matches.is_empty() {
            return Err(tr("没读到对局", "No matches were read"));
        }
        let mut v = aggregate(&matches);
        v["updatedAt"] = json!(chrono::Utc::now().timestamp_millis());
        v["platform"] = json!(api.platform);
        write_json(&meta_file(cache), &v);
        Ok(v)
    })();
    META_BUSY.store(false, Ordering::SeqCst);
    r
}

pub fn cached_meta(cache: &Path) -> Option<Value> {
    read_json(&meta_file(cache))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_paths() {
        assert_eq!(
            icon_url("ASSETS/Maps/TFT/Icons/Items/Hexcore/TFT_Item_BFSword.TFT_Set13.tex"),
            "https://raw.communitydragon.org/latest/game/assets/maps/tft/icons/items/hexcore/tft_item_bfsword.tft_set13.png"
        );
        assert_eq!(icon_url(""), "");
    }

    #[test]
    fn descriptions() {
        let mut vars = HashMap::new();
        vars.insert("ad".to_string(), "0.15".to_string());
        vars.insert("damage".to_string(), "100/150/225".to_string());
        assert_eq!(clean_desc("Gain <b>20%</b> %i:scaleAD% AD<br>Heal", &vars), "Gain 20% AD Heal");
        assert_eq!(clean_desc("+@AD*100@% AD, deals @Damage@ and @Unknown@.", &vars), "+15% AD, deals 100/150/225 and ?.");
        let ab = json!({"variables":[{"name":"Damage","value":[0,100,150,225,0,0,0]},{"name":"Flat","value":[5,5,5,5]}]});
        let v = ability_vars(&ab);
        assert_eq!(v["damage"], "100/150/225");
        assert_eq!(v["flat"], "5");
    }

    #[test]
    fn rounds() {
        assert_eq!(round_label(1), "1-1");
        assert_eq!(round_label(4), "1-4");
        assert_eq!(round_label(5), "2-1");
        assert_eq!(round_label(11), "2-7");
        assert_eq!(round_label(12), "3-1");
    }

    #[test]
    fn regions() {
        assert_eq!(account_region("oc1"), "americas");
        assert_eq!(match_region("oc1"), "sea");
        assert_eq!(match_region("kr"), "asia");
        assert_eq!(match_region("euw1"), "europe");
    }

    fn raw() -> Value {
        json!({
            "items": [
                {"apiName":"TFT_Item_BFSword","name":"暴风大剑","icon":"ASSETS/a.tex","composition":[]},
                {"apiName":"TFT_Item_RecurveBow","name":"反曲之弓","icon":"ASSETS/b.tex","composition":[]},
                {"apiName":"TFT_Item_Spatula","name":"金铲铲","icon":"ASSETS/c.tex","composition":[]},
                {"apiName":"TFT_Item_GuinsoosRageblade","name":"鬼索的狂暴之刃","desc":"<b>攻速</b>","icon":"ASSETS/d.tex","composition":["TFT_Item_RecurveBow","TFT_Item_NeedlesslyLargeRod"]},
                {"apiName":"TFT_Item_Deathblade","name":"死亡之刃","icon":"","composition":["TFT_Item_BFSword","TFT_Item_BFSword"]},
                {"apiName":"TFT9_Item_OldEmblem","name":"旧纹章","icon":"","composition":["TFT_Item_Spatula","TFT_Item_BFSword"]},
                {"apiName":"TFT13_Item_SniperEmblemItem","name":"狙神纹章","icon":"","composition":["TFT_Item_BFSword","TFT_Item_Spatula"]},
                {"apiName":"TFT13_Augment_Thing","name":"某海克斯","isAugment":true,"icon":"","composition":[]}
            ],
            "setData": [
                {"number": 12, "mutator": "TFTSet12", "name": "Old", "champions": [], "traits": []},
                {"number": 13, "mutator": "TFTSet13_Evolved", "name": "Evolved", "champions": [], "traits": []},
                {"number": 13, "mutator": "TFTSet13", "name": "双城之战", "champions": [
                    {"apiName":"TFT13_Jinx","name":"金克丝","cost":5,"traits":["狙神"],"tileIcon":"ASSETS/j.tex","ability":{"name":"超究极","desc":"<b>轰</b>"}},
                    {"apiName":"TFT13_Summon","name":"召唤物","cost":0,"traits":[]},
                    {"apiName":"TFT12_Old","name":"旧","cost":1,"traits":["狙神"]}
                ], "traits": [
                    {"apiName":"TFT13_Sniper","name":"狙神","desc":"远程","icon":"ASSETS/t.tex","effects":[{"minUnits":2,"maxUnits":3,"style":1},{"minUnits":4,"maxUnits":25000,"style":3}]}
                ]}
            ]
        })
    }

    #[test]
    fn extracts_current_set() {
        let v = extract(&raw()).unwrap();
        assert_eq!(v["set"]["number"], 13);
        assert_eq!(v["set"]["name"], "双城之战");
        let champs = v["champions"].as_array().unwrap();
        assert_eq!(champs.len(), 1);
        assert_eq!(champs[0]["traits"][0], "TFT13_Sniper");
        assert_eq!(champs[0]["ability"]["desc"], "轰");
        assert_eq!(v["traits"][0]["breakpoints"][1]["min"], 4);
        assert_eq!(v["components"].as_array().unwrap().len(), 10);
        assert_eq!(v["components"][0]["name"], "暴风大剑");
        let recipes = v["recipes"].as_array().unwrap();
        // Guinsoo's (bow + rod), Deathblade, and the current set's emblem over the old one
        assert_eq!(recipes.len(), 3);
        assert!(recipes.iter().any(|r| r["id"] == "TFT13_Item_SniperEmblemItem"));
        assert!(!recipes.iter().any(|r| r["id"] == "TFT9_Item_OldEmblem"));
        assert!(v["augments"].get("TFT13_Augment_Thing").is_some());
        assert!(v["items"].get("TFT13_Augment_Thing").is_none());
    }

    fn participant(puuid: &str, place: i64, traits: &[(&str, i64, i64)], units: &[(&str, &[&str])], augs: &[&str]) -> Value {
        json!({
            "puuid": puuid,
            "placement": place,
            "level": 8,
            "last_round": 30,
            "augments": augs,
            "traits": traits.iter().map(|(n, u, st)| json!({"name": n, "num_units": u, "style": st, "tier_current": 1})).collect::<Vec<_>>(),
            "units": units.iter().map(|(c, it)| json!({"character_id": c, "itemNames": it, "tier": 2, "rarity": 1})).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn my_game_and_aggregate() {
        let ie: &[&str] = &["TFT_Item_InfinityEdge", "TFT_Item_GuinsoosRageblade", "TFT_Item_LastWhisper"];
        let mk = |id: &str, ps: Vec<Value>| json!({"metadata":{"match_id": id},"info":{"queue_id":1100,"tft_set_number":13,"game_datetime":1,"participants": ps}});
        let mut matches = Vec::new();
        for n in 0..4 {
            matches.push(mk(
                &format!("NA1_{n}"),
                vec![
                    participant("me", 1 + n, &[("TFT13_Sniper", 4, 3), ("TFT13_Family", 3, 2)], &[("TFT13_Jinx", ie), ("TFT13_Vi", &[])], &["TFT13_Augment_Thing"]),
                    participant("x", 8 - n, &[("TFT13_Bruiser", 6, 3)], &[("TFT13_Sion", &[])], &[]),
                ],
            ));
        }
        // a Double Up match is left out
        let mut du = mk("NA1_9", vec![participant("me", 1, &[("TFT13_Sniper", 4, 3)], &[], &[])]);
        du["info"]["queue_id"] = json!(1160);
        matches.push(du);

        let g = my_game(&matches[0], "me").unwrap();
        assert_eq!(g["placement"], 1);
        assert_eq!(g["traits"][0]["id"], "TFT13_Sniper");
        assert_eq!(g["units"][0]["id"], "TFT13_Jinx");
        assert!(my_game(&matches[0], "nobody").is_none());

        let a = aggregate(&matches);
        assert_eq!(a["matches"], 4);
        assert_eq!(a["boards"], 8);
        let comps = a["comps"].as_array().unwrap();
        assert_eq!(comps.len(), 2);
        // places 1..4 -> avg 2.5, listed first
        assert_eq!(comps[0]["traits"][0], "TFT13_Sniper");
        assert_eq!(comps[0]["avg"], 2.5);
        assert_eq!(comps[0]["top4"], 1.0);
        let jinx = comps[0]["units"].as_array().unwrap().iter().find(|u| u["id"] == "TFT13_Jinx").unwrap();
        assert_eq!(jinx["items"].as_array().unwrap().len(), 3);
        let champ = a["champions"].as_array().unwrap().iter().find(|c| c["id"] == "TFT13_Jinx").unwrap();
        assert_eq!(champ["builds"][0]["games"], 4);
        assert_eq!(a["augments"][0]["id"], "TFT13_Augment_Thing");
    }

    #[test]
    fn keys_and_refusals() {
        assert_eq!(clean_key(" RGAPI-2ffa87b9-102d\u{200b}\n"), "RGAPI-2ffa87b9-102d");
        let acct = "https://americas.api.riotgames.com/riot/account/v1/accounts/by-riot-id/x/y";
        let tft = "https://americas.api.riotgames.com/tft/match/v1/matches/by-puuid/p/ids?count=20";
        assert!(refusal(acct, 403, "Forbidden").contains("过期"));
        assert!(refusal(acct, 404, "").contains("Riot ID"));
        assert!(refusal(tft, 403, "Forbidden").contains("没有云顶接口"));
    }

    #[test]
    fn url_encoding() {
        assert_eq!(enc("Kero Ro"), "Kero%20Ro");
        assert_eq!(enc("中"), "%E4%B8%AD");
    }
}
