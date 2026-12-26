//! Optional feeds use independent workers. The main thread receives only parsed
//! results, and a response for a source removed in Settings is discarded.
use crate::{
    jobs::Found,
    state::{Act, Field, State, To, Toast},
    views,
};
use rusqlite::{Connection, OpenFlags};
use smooth_core::{
    agents::{self, Agent, Row},
    config::{Agents, Seat},
    date::Date,
    feeds::{self, Town, Weather},
    i18n::tr,
    ics, search,
    usage::{self, Plan},
};
use smooth_platform::{notify::Note, util};
use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

struct Feed<K, V> {
    key: Option<K>,
    next: Option<Instant>,
    pending: Option<JoinHandle<Option<V>>>,
}
impl<K, V> Default for Feed<K, V> {
    fn default() -> Self {
        Self { key: None, next: None, pending: None }
    }
}

impl<K: PartialEq + Clone + Send + 'static, V: Send + 'static> Feed<K, V> {
    /// Clear stale results immediately on a change, but retain the previous
    /// successful reading of the same source if a refresh fails.
    fn poll(&mut self, key: Option<&K>, seconds: u64, load: impl FnOnce(K) -> Option<V> + Send + 'static) -> Option<Option<V>> {
        let changed = self.key.as_ref() != key;
        if changed {
            self.key = key.cloned();
            self.next = None;
            self.pending = None;
        }
        let now = Instant::now();
        if self.pending.as_ref().is_some_and(|h| h.is_finished()) {
            let received = self.pending.take()?.join().ok().flatten();
            self.next = Some(now + Duration::from_secs(if received.is_some() { seconds } else { seconds.min(120) }));
            return received.map(Some);
        }
        if let Some(k) = key.filter(|_| self.pending.is_none() && self.next.is_none_or(|t| now >= t)) {
            let k = k.clone();
            self.pending = Some(thread::spawn(move || load(k)));
        }
        changed.then_some(None)
    }
}

#[derive(Clone, PartialEq)]
struct Sources {
    codex: bool,
    t3: bool,
    custom: Vec<String>,
}

#[derive(Default)]
pub(super) struct Feeds {
    town_query: Option<String>,
    towns: Feed<String, Vec<Town>>,
    weather: Feed<Town, Weather>,
    github: Feed<String, Vec<(Date, u8, u32)>>,
    events: Feed<Vec<String>, HashMap<String, Vec<ics::Event>>>,
    calendars: HashMap<String, Vec<ics::Event>>,
    limits: Feed<Sources, (Vec<Plan>, Found, bool)>,
    agents: Feed<(SystemTime, u64), Vec<Agent>>,
    previous: HashMap<(String, String, i64), f32>,
}

impl Feeds {
    pub(super) fn tick(&mut self, st: &mut State) -> bool {
        let mut changed = false;
        if let Some(towns) = self.towns.poll(self.town_query.as_ref(), 3600, |name| {
            let lang = if smooth_core::i18n::polish() { "pl" } else { "en" };
            let url = format!("https://geocoding-api.open-meteo.com/v1/search?count=6&language={lang}&name={}", search::encode(&name));
            Some(https(&url).map_or_else(Vec::new, |json| feeds::towns(&json)))
        }) {
            if towns.is_some() {
                self.town_query = None;
                self.towns = Feed::default();
            }
            st.towns = towns.unwrap_or_default();
            changed = true;
        }
        let cfg = &st.cfg;
        if let Some(w) = self.weather.poll(cfg.weather.town.as_ref(), 900, weather) {
            st.weather = w;
            changed = true;
        }
        let account = &cfg.feeds.github;
        if let Some(days) = self.github.poll(valid_account(account).then_some(account), 1800, |name| Some(feeds::contributions(&https(&format!("https://github.com/users/{name}/contributions"))?))) {
            st.github = days.unwrap_or_default();
            changed = true;
        }
        let urls = &cfg.feeds.calendars;
        if let Some(events) = self.events.poll((!urls.is_empty()).then_some(urls), 1800, calendars) {
            // One unavailable calendar must not erase others, but removed
            // addresses must stop contributing events immediately.
            self.calendars.retain(|url, _| urls.contains(url));
            self.calendars.extend(events.unwrap_or_default());
            st.events = self.calendars.values().flatten().cloned().collect();
            st.events.sort_by_key(|e| e.start);
            changed = true;
        }
        let sources = Sources { codex: cfg.ai.codex, t3: cfg.ai.t3, custom: cfg.ai.sources.clone() };
        if let Some(limits) = self.limits.poll(Some(&sources), if sources.custom.iter().any(|s| s.starts_with("https://")) { 300 } else { 60 }, |s| Some(limits(s))) {
            let (plans, found, connected) = limits.unwrap_or_default();
            changed |= st.accounts != plans || st.found.t3 != found.t3 || st.found.own != found.own || (!st.claude_ready && connected);
            st.accounts = plans;
            st.found = found;
            st.claude_ready |= connected;
        }
        let mut alert = None;
        let now = util::now();
        for (p, seat) in st.accounts.iter().zip(usage::seats(&cfg.ai, &st.accounts)) {
            for w in &p.windows {
                let w = w.current(now);
                let before = self.previous.insert((p.id.clone(), w.label.clone(), w.length), w.used);
                if let Some(turn) = before.and_then(|used| usage::turn(used, w.used)).filter(|_| cfg.ai.warn && seat != Seat::Hidden) {
                    let message = match turn {
                        usage::Turn::Fresh => tr("limit is back"),
                        usage::Turn::NearlyOut => tr("limit nearly used up"),
                    };
                    alert = Some((p.name.clone(), format!("{message} · {}", views::bar::limit(&cfg.ai, w.used)), To::Sender));
                    changed = true;
                }
            }
        }
        // Avoid even opening T3's database unless requested. The WAL timestamp
        // changes on a commit even when the database file itself has not.
        let stamp = if cfg.alerts.agents == Agents::Off {
            None
        } else {
            let file = database();
            fs::metadata(file.with_extension("sqlite-wal")).or_else(|_| fs::metadata(file)).ok().and_then(|m| Some((m.modified().ok()?, m.len())))
        };
        // While a query is running, let it finish first. A constantly
        // changing WAL would otherwise invalidate every completed query.
        let query = if self.agents.pending.is_some() { self.agents.key } else { stamp };
        if stamp.is_none() {
            changed |= st.agents.take().is_some();
            self.agents = Feed::default();
        } else if let Some(Some(current)) = self.agents.poll(query.as_ref(), 300, |_| read_agents(&database())) {
            if let Some(old) = &st.agents {
                let news = agents::news(old, &current).into_iter().filter(|a| a.phase.wanted(cfg.alerts.agents)).max_by_key(|a| a.phase.waits());
                if let Some(a) = news.filter(|_| !st.t3().is_some_and(|app| st.owner.get(&st.active) == Some(&app.id))) {
                    alert = Some((a.title.clone(), format!("{} · {}", views::bar::doing(a.phase), a.project), To::Thread(a.id.clone())));
                }
            }
            changed |= st.agents.as_ref() != Some(&current);
            st.agents = Some(current);
        }
        if let Some((title, body, to)) = alert.filter(|_| !cfg.alerts.do_not_disturb && cfg.alerts.in_pill && !st.timer.as_ref().is_some_and(|t| t.focus)) {
            notify(st, &title, &body, to);
        }
        changed
    }

    pub(super) fn action(&mut self, st: &mut State, a: Act) -> bool {
        match a {
            Act::Submit(f) => {
                let text = st.draft(f).trim().to_string();
                match f {
                    Field::Town => {
                        self.town_query = (!text.is_empty()).then_some(text);
                        st.towns.clear();
                        return false;
                    }
                    Field::Github => {
                        let name = text.trim_end_matches('/').rsplit(['/', '@']).next().unwrap_or("");
                        if !name.is_empty() && !valid_account(name) {
                            return false;
                        }
                        st.cfg.feeds.github = name.into();
                    }
                    Field::Limits | Field::Calendar => {
                        let mut url = text.trim_matches('"').to_owned();
                        if f == Field::Calendar {
                            url = url.replacen("webcal://", "https://", 1);
                        }
                        if !valid_https(&url) && !(f == Field::Limits && Path::new(&url).is_absolute() && Path::new(&url).is_file()) {
                            notify(st, tr("That did not work"), tr("Only addresses that start with https:// work"), To::Sender);
                            return false;
                        }
                        let list = if f == Field::Calendar { &mut st.cfg.feeds.calendars } else { &mut st.cfg.ai.sources };
                        if !list.contains(&url) {
                            list.push(url);
                        }
                        st.drafts.remove(&f);
                    }
                    _ => return false,
                }
            }
            Act::Town(t) => {
                self.town_query = None;
                st.cfg.weather.town = Some(t);
                st.drafts.remove(&Field::Town);
                st.towns.clear();
            }
            Act::Agent(id) => {
                if let Some(env) = small_file(&t3_root().join("userdata/environment-id")) {
                    let url = format!("t3code://threads/{}/{}", search::encode(env.trim()), search::encode(&id));
                    let _ = gio::AppInfo::launch_default_for_uri(&url, None::<&gio::AppLaunchContext>);
                }
                return false;
            }
            Act::ClaudeSetup => {
                match configure(&claude_settings(), &status_command().unwrap_or_default(), true) {
                    Ok(()) => {
                        st.claude_ready = true;
                        notify(st, "Claude Code", tr("Connected. The limits appear after its next answer."), To::Sender);
                    }
                    Err(e) => {
                        eprintln!("Claude status line: {e}");
                        notify(st, "Claude Code", tr("That did not work"), To::Sender);
                    }
                }
                return false;
            }
            _ => return false,
        }
        st.field = None;
        true
    }
}

fn notify(st: &mut State, title: &str, body: &str, to: To) {
    let app = if matches!(to, To::Thread(_)) { "T3 Code" } else { smooth_core::APP };
    let note = Note { id: 0, title: title.into(), body: body.into(), app: app.into(), aumid: String::new(), face: None, link: None, at: util::now() };
    st.toast = Some(Toast { note, until: Instant::now() + Duration::from_secs(st.cfg.alerts.seconds.into()), to });
}

fn valid_account(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}
fn valid_https(url: &str) -> bool {
    url.strip_prefix("https://").is_some_and(|s| !s.is_empty() && !s.starts_with('/') && !s.split('/').next().unwrap_or("").contains('@'))
        && !url.contains(['"', '\\'])
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn https(url: &str) -> Option<String> {
    if !valid_https(url) {
        return None;
    }
    // Feed addresses may be secret. Keep them out of argv, logs and shell
    // expansion. Disable .curlrc as well as non-HTTPS redirects.
    let mut child = Command::new("curl")
        .args([
            "-q",
            "--silent",
            "--fail",
            "--globoff",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "4",
            "--max-time",
            "12",
            "--max-filesize",
            "8388608",
            "--config",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let sent = writeln!(child.stdin.take()?, "url = \"{url}\"");
    let response = child.wait_with_output().ok()?;
    sent.ok()?;
    if !response.status.success() {
        return None;
    }
    String::from_utf8(response.stdout).ok()
}

fn weather(t: Town) -> Option<Weather> {
    let url=format!("https://api.open-meteo.com/v1/forecast?latitude={:.3}&longitude={:.3}&current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code,is_day&hourly=temperature_2m,weather_code,precipitation_probability&daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=7",t.lat,t.lon);
    feeds::weather(&https(&url)?)
}

fn calendars(urls: Vec<String>) -> Option<HashMap<String, Vec<ics::Event>>> {
    let today = Date::of(util::local_now());
    let mut calendars = HashMap::new();
    for url in urls {
        if let Some(text) = https(&url).filter(|s| s.contains("BEGIN:VCALENDAR")) {
            calendars.insert(url, ics::events(&text, today.add(-60), today.add(370), &util::to_local));
        }
    }
    (!calendars.is_empty()).then_some(calendars)
}

fn small_file(path: &Path) -> Option<String> {
    let m = path.metadata().ok()?;
    if !m.is_file() || m.len() > 8 << 20 {
        return None;
    }
    fs::read_to_string(path).ok()
}
fn age(p: &Path) -> Option<i64> {
    Some(p.metadata().ok()?.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64)
}
fn root(variable: &str, fallback: &str) -> PathBuf {
    std::env::var_os(variable).map(PathBuf::from).unwrap_or_else(|| glib::home_dir().join(fallback))
}
fn t3_root() -> PathBuf {
    root("T3CODE_HOME", ".t3")
}
fn database() -> PathBuf {
    t3_root().join("userdata/statev2.sqlite")
}

fn codex(sessions: &Path) -> Option<Plan> {
    fn newest(p: &Path, n: usize) -> Vec<PathBuf> {
        let mut children: Vec<_> = fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect();
        children.sort_unstable_by(|a, b| b.cmp(a));
        children.truncate(n);
        children
    }
    let days = newest(sessions, 2).into_iter().flat_map(|y| newest(&y, 2)).flat_map(|m| newest(&m, 4));
    let mut files: Vec<_> = days.take(6).flat_map(|d| newest(&d, 256)).filter(|f| f.extension().is_some_and(|s| s == "jsonl")).filter_map(|f| Some((age(&f)?, f))).collect();
    files.sort_unstable_by(|a, b| b.cmp(a));
    files.iter().take(5).find_map(|(at, path)| {
        let mut f = fs::File::open(path).ok()?;
        let len = f.metadata().ok()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(512 << 10))).ok()?;
        let mut tail = vec![];
        f.take(512 << 10).read_to_end(&mut tail).ok()?;
        usage::codex(&String::from_utf8_lossy(&tail), *at)
    })
}

fn limits(s: Sources) -> (Vec<Plan>, Found, bool) {
    let mut found = Found::default();
    let mut all = vec![];
    let cache = t3_root().join("caches");
    if cache.is_dir() {
        let mut t3 = vec![];
        if s.t3 {
            for p in fs::read_dir(cache).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|p| p.extension().is_some_and(|x| x == "json")) {
                t3.extend(small_file(&p).and_then(|text| usage::t3(&text)));
            }
            let newest = t3.iter().map(|p| p.seen).max().unwrap_or(0);
            t3.retain(|p| p.seen > newest.saturating_sub(86400));
        }
        found.t3 = Some(t3.len());
        all.extend(t3);
    }
    if s.codex {
        all.extend(codex(&root("CODEX_HOME", ".codex").join("sessions")));
    }
    let claude = util::data_dir().join("claude.json");
    all.extend(small_file(&claude).and_then(|text| usage::claude(&text, age(&claude)?)));
    for source in s.custom {
        let (json, at) = if source.starts_with("https://") {
            (https(&source), util::now())
        } else {
            let p = Path::new(&source);
            (small_file(p), age(p).unwrap_or(0))
        };
        let plans = json.map(|text| usage::own(&text, &source, at)).unwrap_or_default();
        found.own.push(plans.len());
        all.extend(plans);
    }
    let mut plans = usage::merge(all);
    plans.sort_by_key(|p| match p.id.as_str() {
        "claude" => 0,
        "codex" => 1,
        _ => 2,
    });
    (plans, found, claude.is_file())
}

/// Select only state and titles. A new or unrecognised T3 schema can be
/// ignored without disturbing the database or the shell.
fn read_agents(path: &Path) -> Option<Vec<Agent>> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    conn.busy_timeout(Duration::from_millis(100)).ok()?;
    let mut query = conn
        .prepare(
            r"
SELECT t.thread_id, t.title,
  (SELECT p.title FROM projection_projects p WHERE p.project_id = t.project_id),
  CASE json_extract(t.payload_json, '$.lineage.relationshipToParent')
    WHEN 'subagent' THEN json_extract(t.payload_json, '$.lineage.parentThreadId') END,
  r.run_id, r.status,
  EXISTS (SELECT 1 FROM orchestration_v2_projection_runs q WHERE q.thread_id = t.thread_id AND q.status = 'queued'),
  (SELECT q.kind FROM orchestration_v2_projection_runtime_requests q
    WHERE q.thread_id = t.thread_id AND q.status = 'pending' ORDER BY q.created_at DESC LIMIT 1),
  (SELECT json_extract(p.payload_json, '$.pendingBackgroundTasks') FROM orchestration_v2_projection_provider_threads p
    WHERE p.provider_thread_id = t.active_provider_thread_id)
FROM orchestration_v2_projection_threads t
LEFT JOIN orchestration_v2_projection_runs r ON r.run_id = (
  SELECT l.run_id FROM orchestration_v2_projection_runs l
  WHERE l.thread_id = t.thread_id AND l.status <> 'queued' ORDER BY l.ordinal DESC LIMIT 1)
WHERE t.updated_at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?1 || ' days')
  AND t.archived_at IS NULL AND t.deleted_at IS NULL LIMIT 2048",
        )
        .ok()?;
    let rows = query
        .query_map([2], |r| {
            let s = |i: usize| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
            Ok(Row { id: s(0)?, title: s(1)?, project: s(2)?, parent: s(3)?, run: s(4)?, status: s(5)?, queued: r.get(6)?, request: s(7)?, background: s(8)? })
        })
        .ok()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .ok()?;
    Some(agents::agents(&rows))
}

fn claude_settings() -> PathBuf {
    root("CLAUDE_CONFIG_DIR", ".claude").join("settings.json")
}
fn status_command() -> io::Result<String> {
    let exe = std::env::current_exe()?;
    let path = exe.to_str().ok_or_else(|| io::Error::other("Invalid executable path"))?;
    Ok(format!("'{}' --claude-statusline", path.replace('\'', "'\"'\"'")))
}

fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension(format!("smooth-{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all()).and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

/// Explicit Connect only. Never replace a user's own command or remove
/// anything but the exact command the running installation added.
fn configure(path: &Path, command: &str, connect: bool) -> io::Result<()> {
    if command.is_empty() || path.is_symlink() {
        return Err(io::Error::other("Cannot safely update Claude settings"));
    }
    let mut settings: serde_json::Value = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if !connect {
                return Ok(());
            }
            serde_json::json!({})
        }
        Err(e) => return Err(e),
    };
    let m = settings.as_object_mut().ok_or_else(|| io::Error::other("Invalid Claude settings"))?;
    let line = serde_json::json!({"type":"command","command":command});
    if connect {
        if let Some(existing) = m.get("statusLine") {
            return if existing == &line { Ok(()) } else { Err(io::Error::other("Keeping the existing status line")) };
        }
        m.insert("statusLine".into(), line);
    } else if m.get("statusLine") == Some(&line) {
        m.remove("statusLine");
    } else {
        return Ok(());
    }
    replace_file(path, &serde_json::to_vec_pretty(&settings)?)
}

pub(super) fn disconnect_claude() -> io::Result<()> {
    configure(&claude_settings(), &status_command()?, false)
}

pub(super) fn claude_statusline() -> io::Result<()> {
    let mut data = String::new();
    io::stdin().take(1024 * 1024).read_to_string(&mut data)?;
    let Some(plan) = usage::claude(&data, util::now()) else {
        println!("Claude");
        return Ok(());
    };
    // The status JSON can contain a session path and project metadata. Only
    // write the numeric fields that the widget actually uses.
    let mut limits = serde_json::json!({"rate_limits":{}});
    let mut label = String::from("Claude");
    for w in plan.windows {
        let (key, period) = if w.length < 86400 { ("five_hour", "5h") } else { ("seven_day", "7d") };
        limits["rate_limits"][key] = serde_json::json!({"used_percentage":w.used,"resets_at":w.resets_at});
        label += &format!(" · {period} {:.0}% left", 100. - w.used);
    }
    println!("{label}");
    let dir = util::data_dir();
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    replace_file(&dir.join("claude.json"), &serde_json::to_vec(&limits)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_curl_directives_and_userinfo() {
        for url in ["file:///tmp/auth", "https://a\nurl = file:///tmp", "https://a/b\" x", "https://user@host", "https:///"] {
            assert!(!valid_https(url));
        }
        assert!(valid_https("https://example.org/my.ics?key=123%204"));
        assert!(!valid_account("foo?x"));
    }
    #[test]
    fn disabled_source_discards_pending_response() {
        let mut feed = Feed::default();
        assert_eq!(feed.poll(Some(&1), 300, Some), Some(None));
        assert_eq!(feed.poll(None, 300, Some), Some(None));
        assert!(feed.pending.is_none());
        assert!(feed.poll(None, 300, Some).is_none());
    }
    fn temp() -> PathBuf {
        glib::mkdtemp(std::env::temp_dir().join("smooth-test-XXXXXX")).unwrap()
    }
    #[test]
    fn status_line_retains_user_settings() {
        let dir = temp();
        let path = dir.join("settings.json");
        fs::write(&path, r#"{"statusLine":{"command":"mine"}}"#).unwrap();
        assert!(configure(&path, "smooth", true).is_err());
        configure(&path, "smooth", false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"statusLine":{"command":"mine"}}"#);
        fs::write(&path, r#"{"theme":"dark"}"#).unwrap();
        configure(&path, "smooth", true).unwrap();
        configure(&path, "smooth", false).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&path).unwrap()).unwrap(), serde_json::json!({"theme":"dark"}));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn codex_limits_from_session_fixture() {
        let root = temp();
        let day = root.join("2026/01/02");
        fs::create_dir_all(&day).unwrap();
        fs::write(day.join("session.jsonl"), r#"{"payload":{"rate_limits":{"primary":{"used_percent":58,"resets_at":2000000000}}}}"#).unwrap();
        assert_eq!(codex(&root).unwrap().windows[0].used, 58.);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn agent_database_is_optional_and_read_only() {
        let dir = temp();
        let p = dir.join("statev2.sqlite");
        assert!(read_agents(&p).is_none());
        assert!(!p.exists());
        let db = Connection::open(&p).unwrap();
        db.execute_batch(
            "
        CREATE TABLE projection_projects(project_id,title);
        CREATE TABLE orchestration_v2_projection_threads(thread_id,title,project_id,payload_json,active_provider_thread_id,updated_at,archived_at,deleted_at);
        CREATE TABLE orchestration_v2_projection_runs(run_id,status,ordinal,thread_id);
        CREATE TABLE orchestration_v2_projection_runtime_requests(kind,thread_id,status,created_at);
        CREATE TABLE orchestration_v2_projection_provider_threads(payload_json,provider_thread_id);
        INSERT INTO orchestration_v2_projection_threads VALUES ('a','Hello',1,'{}',NULL,'2999',NULL,NULL);
        INSERT INTO orchestration_v2_projection_runs VALUES ('run','completed',1,'a');",
        )
        .unwrap();
        drop(db);
        let before = fs::read(&p).unwrap();
        assert_eq!(read_agents(&p).unwrap()[0].phase, agents::Phase::Done);
        assert_eq!(fs::read(&p).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }
}
