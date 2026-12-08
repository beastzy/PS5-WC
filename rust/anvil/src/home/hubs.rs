//! Controller-operated game, media, display, and welcome pages.
use super::{
    bounded, image,
    native::{label, Align},
    steam_achievements::{AchievementCache, GameProgress},
    visual::{paint_hub_panel, Layout, Rect},
    Entry, Home, HomeAction, Overlay, Page,
};
use crate::{capture::Media, display_settings::Display, state::Backend, AnvilState};
use cairo::Context;
use smithay::{
    input::keyboard::Keysym,
    output::Mode,
    reexports::calloop::channel::{channel, Event},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    sync::mpsc::{self, Sender},
};

#[derive(Clone, Debug)]
enum View {
    Game(Entry, Option<String>),
    Collections(Option<Entry>),
    Collection(String),
    Name(Entry),
    Gallery(Option<String>),
    Image(Media),
    Customize,
    Displays,
    Modes(Display),
    Confirm(String),
}

#[derive(Debug)]
enum Request {
    Game(String),
    Welcome,
}

#[derive(Debug, Default)]
pub(super) struct Hubs {
    stack: Vec<(View, usize)>,
    row: usize,
    entered: Option<std::time::Instant>,
    collections: BTreeMap<String, BTreeSet<String>>,
    presets: BTreeMap<String, u8>,
    pub(super) welcome_focus: Option<usize>,
    widgets: u8,
    theme: u8,
    wallpaper: PathBuf,
    playtime: BTreeMap<String, Option<u64>>,
    achievements: BTreeMap<u32, GameProgress>,
    welcome_achievement: Option<String>,
    downloads: Option<SteamDownloads>,
    recent: Option<(String, u64)>,
    requests: Option<Sender<Request>>,
    displays: Vec<Display>,
    pub(super) media: Vec<Media>,
}

impl Hubs {
    pub(super) fn load(root: &std::path::Path) -> Self {
        let custom_wallpaper = root.join("state/welcome-theme/wallpaper.png");
        let wallpaper = if custom_wallpaper.is_file() {
            custom_wallpaper
        } else {
            root.join("assets/ui/welcome-hub-wallpaper.png")
        };
        let mut hubs = Self {
            widgets: 31,
            wallpaper,
            ..Default::default()
        };
        for line in fs::read_to_string(root.join("state/hubs.conf"))
            .unwrap_or_default()
            .lines()
        {
            let parts: Vec<_> = line.split('\t').collect();
            match parts.as_slice() {
                [key @ ("welcome" | "welcome-v2"), _, widgets, theme] => {
                    hubs.widgets = widgets.parse::<u8>().unwrap_or(31) & 31;
                    if *key == "welcome" {
                        hubs.widgets |= 16;
                    }
                    hubs.theme = theme.parse::<u8>().unwrap_or(0).min(2);
                }
                ["collection", name, ids @ ..] if !name.is_empty() => {
                    hubs.collections.insert(
                        (*name).into(),
                        ids.iter()
                            .filter(|id| numeric(id))
                            .map(|id| (*id).into())
                            .collect(),
                    );
                }
                ["preset", id, value] if numeric(id) => {
                    hubs.presets
                        .insert((*id).into(), value.parse::<u8>().unwrap_or(0).min(2));
                }
                _ => (),
            }
        }
        hubs
    }
    fn view(&self) -> Option<&View> {
        self.stack.last().map(|(view, _)| view)
    }
    fn media<'a>(&'a self, group: Option<&'a str>) -> impl Iterator<Item = &'a Media> + 'a {
        self.media
            .iter()
            .filter(move |item| group.is_none_or(|group| item.group == group))
    }
    fn save(&self, root: &std::path::Path) -> std::io::Result<()> {
        use std::fmt::Write;
        let mut text = format!("welcome-v2\t1\t{}\t{}\n", self.widgets, self.theme);
        for (name, ids) in &self.collections {
            let _ = write!(text, "collection\t{name}");
            for id in ids {
                let _ = write!(text, "\t{id}");
            }
            text.push('\n');
        }
        for (id, preset) in &self.presets {
            let _ = writeln!(text, "preset\t{id}\t{preset}");
        }
        crate::display_settings::store(root, "hubs.conf", &text)
    }
    pub(crate) fn preset(&self, id: &str) -> u8 {
        self.presets.get(id).copied().unwrap_or(0)
    }
}

const WIDGETS: [&str; 5] = [
    "Controller Battery",
    "Steam Achievements",
    "Steam Downloads",
    "Recent Captures",
    "Recently Played",
];
const WHITE: (f64, f64, f64) = (0.95, 0.96, 1.0);
const GREY: (f64, f64, f64) = (0.65, 0.71, 0.80);
fn numeric(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}
fn mode_name(mode: Mode) -> String {
    format!(
        "{} × {} · {:.2} Hz",
        mode.size.w,
        mode.size.h,
        f64::from(mode.refresh) / 1000.0
    )
}

pub(super) fn install<B: Backend + 'static>(state: &mut AnvilState<B>) {
    enum Update {
        Game(String, Option<u64>),
        Welcome(WelcomeSnapshot),
    }
    let (send, receive) = channel();
    if state
        .handle
        .insert_source(receive, |event, _, state| {
            match event {
                Event::Msg(Update::Game(id, minutes)) => {
                    state.home.hubs.playtime.insert(id, minutes);
                }
                Event::Msg(Update::Welcome(snapshot)) => {
                    if !state.home.apply_welcome_snapshot(snapshot) {
                        return;
                    }
                }
                Event::Closed => return,
            }
            state.home.changed();
        })
        .is_err()
    {
        return;
    }
    let (requests, jobs) = mpsc::channel();
    state.home.hubs.requests = Some(requests);
    state.home.refresh_welcome();
    use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
    let interval = std::time::Duration::from_secs(5);
    let _ = state
        .handle
        .insert_source(Timer::from_duration(interval), move |_, _, state| {
            if state.home.visible
                && ((state.home.page == Page::Games && state.home.overlay == Overlay::None)
                    || matches!(state.home.hubs.view(), Some(View::Game(..))))
            {
                state.home.refresh_welcome();
            }
            TimeoutAction::ToDuration(interval)
        });
    std::thread::spawn(move || {
        let steam = super::steam_directory();
        let mut achievements = AchievementCache::default();
        for request in jobs {
            let update = match request {
                Request::Game(id) => {
                    let minutes = steam.as_deref().and_then(|path| steam_minutes(path, &id));
                    Update::Game(id, minutes)
                }
                Request::Welcome => Update::Welcome(welcome_snapshot(steam.as_deref(), &mut achievements)),
            };
            if send.send(update).is_err() {
                break;
            }
        }
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SteamDownloads {
    count: usize,
    bytes: u64,
    received: u64,
}

struct WelcomeSnapshot {
    achievements: BTreeMap<u32, GameProgress>,
    downloads: Option<SteamDownloads>,
    recent: Option<(String, u64)>,
}

fn welcome_snapshot(steam: Option<&std::path::Path>, cache: &mut AchievementCache) -> WelcomeSnapshot {
    let account = steam.and_then(steam_account);
    WelcomeSnapshot {
        achievements: steam
            .zip(account)
            .map(|(steam, account)| cache.read(steam, account))
            .unwrap_or_default(),
        downloads: steam.map(downloads),
        recent: steam.zip(account).and_then(|(steam, account)| {
            let config = account_config(steam, account)?;
            recent_game(&config)
        }),
    }
}

fn downloads(steam: &std::path::Path) -> SteamDownloads {
    let mut libraries = BTreeSet::from([steam.to_owned()]);
    if let Ok(vdf) = fs::read_to_string(steam.join("steamapps/libraryfolders.vdf")) {
        libraries.extend(
            vdf.lines()
                .filter_map(|line| super::field(line, "path"))
                .map(PathBuf::from),
        );
    }
    let mut pending = BTreeMap::new();
    for library in libraries {
        let apps = library.join("steamapps");
        for entry in fs::read_dir(apps.join("downloading"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                let name = entry.file_name();
                if let Some(id) = name.to_str().filter(|id| numeric(id)) {
                    pending.entry(id.to_owned()).or_insert((0, 0));
                }
            }
        }
        for entry in fs::read_dir(&apps).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_prefix("appmanifest_"))
                .and_then(|name| name.strip_suffix(".acf"))
                .filter(|id| numeric(id))
            else {
                continue;
            };
            let Ok(manifest) = fs::read_to_string(entry.path()) else {
                continue;
            };
            let bytes = |key| {
                manifest
                    .lines()
                    .find_map(|line| super::field(line, key))
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0)
            };
            let total = bytes("BytesToDownload");
            let received = bytes("BytesDownloaded");
            if total > received {
                pending.insert(id.to_owned(), (total, received));
            }
        }
    }
    SteamDownloads {
        count: pending.len(),
        bytes: pending
            .values()
            .fold(0u64, |total, item| total.saturating_add(item.0)),
        received: pending
            .values()
            .fold(0u64, |total, item| total.saturating_add(item.1)),
    }
}

fn children(mut text: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || loop {
        let end = text.find('\n')?;
        let line = text[..end].trim();
        text = &text[end + 1..];
        let Some(key) = line
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .filter(|key| !key.contains('"'))
        else {
            continue;
        };
        let Some(body) = text.trim_start().strip_prefix('{') else {
            continue;
        };
        let mut depth = 1;
        let mut quoted = false;
        let mut escaped = false;
        for (position, ch) in body.char_indices() {
            if quoted && escaped {
                escaped = false;
            } else if quoted && ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = !quoted;
            } else if !quoted && ch == '{' {
                depth += 1;
            } else if !quoted && ch == '}' {
                depth -= 1;
                if depth == 0 {
                    text = &body[position + 1..];
                    return Some((key, &body[..position]));
                }
            }
        }
        return None;
    })
}
fn section<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    children(text).find_map(|(key, body)| {
        if key.eq_ignore_ascii_case(name) {
            Some(body)
        } else {
            section(body, name)
        }
    })
}
fn steam_account(steam: &std::path::Path) -> Option<u32> {
    let users = fs::read_to_string(steam.join("config/loginusers.vdf")).ok()?;
    children(section(&users, "users")?)
        .filter_map(|(id, body)| {
            let account =
                u32::try_from(id.parse::<u64>().ok()?.checked_sub(76561197960265728)?).ok()?;
            let path = steam.join(format!("userdata/{account}/config/localconfig.vdf"));
            if !path.is_file() {
                return None;
            }
            let get = |key| body.lines().find_map(|line| super::field(line, key));
            let most_recent = get("MostRecent").as_deref() == Some("1");
            let timestamp = get("timestamp")
                .or_else(|| get("Timestamp"))
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);
            Some(((most_recent, timestamp), account))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, account)| account)
}

fn account_config(steam: &std::path::Path, account: u32) -> Option<String> {
    fs::read_to_string(steam.join(format!("userdata/{account}/config/localconfig.vdf"))).ok()
}

fn steam_minutes(steam: &std::path::Path, id: &str) -> Option<u64> {
    let config = account_config(steam, steam_account(steam)?)?;
    section(section(&config, "apps")?, id)?
        .lines()
        .find_map(|line| super::field(line, "Playtime"))?
        .parse()
        .ok()
}

fn recent_game(config: &str) -> Option<(String, u64)> {
    children(section(config, "apps")?)
        .filter_map(|(id, body)| {
            if !numeric(id) {
                return None;
            }
            let number = |key| {
                body.lines()
                    .find_map(|line| super::field(line, key))
                    .and_then(|value| value.parse::<u64>().ok())
            };
            Some((id, number("LastPlayed")?, number("Playtime").unwrap_or(0)))
        })
        .filter(|(_, last, _)| *last > 0)
        .max_by_key(|(_, last, _)| *last)
        .map(|(id, _, minutes)| (id.to_owned(), minutes))
}

impl Home {
    pub(super) fn hub_progress(&self, now: std::time::Instant) -> f64 {
        if self.reduced_motion {
            return 1.0;
        }
        let t = self.hubs.entered.map_or(1.0, |start| {
            (now.saturating_duration_since(start).as_secs_f64() / 0.22).clamp(0.0, 1.0)
        });
        1.0 - (1.0 - t).powi(3)
    }
    pub(crate) fn game_preset(&self, id: &str) -> u8 {
        self.hubs.preset(id)
    }
    pub(super) fn open_game_hub(&mut self) {
        let Some(entry) = self.favorite_entry().cloned() else {
            return;
        };
        self.game_hub(entry);
    }
    fn game_hub(&mut self, entry: Entry) {
        if let Some(requests) = &self.hubs.requests {
            let _ = requests.send(Request::Game(entry.id.clone()));
        }
        self.refresh_welcome();
        self.open_hub(View::Game(entry, None));
    }
    pub(super) fn open_collections(&mut self) {
        self.open_hub(View::Collections(None));
    }
    pub(super) fn open_welcome_hub(&mut self) {
        self.open_page(super::Page::Games);
        self.game = 0;
        self.reset_welcome_focus();
        self.refresh_welcome();
        self.changed();
    }

    pub(super) fn customize_welcome(&mut self) {
        self.open_hub(View::Customize);
    }

    pub(super) fn refresh_welcome(&self) {
        if let Some(requests) = &self.hubs.requests {
            let _ = requests.send(Request::Welcome);
        }
    }

    fn apply_welcome_snapshot(&mut self, snapshot: WelcomeSnapshot) -> bool {
        if (
            &self.hubs.achievements,
            self.hubs.downloads.as_ref(),
            self.hubs.recent.as_ref(),
        ) == (
            &snapshot.achievements,
            snapshot.downloads.as_ref(),
            snapshot.recent.as_ref(),
        ) {
            return false;
        }
        self.hubs.achievements = snapshot.achievements;
        self.hubs.downloads = snapshot.downloads;
        self.hubs.recent = snapshot.recent;
        self.scene.invalidate_welcome_cards();
        true
    }

    pub(super) fn load_welcome_preview(&mut self) {
        let steam = super::steam_directory();
        self.apply_welcome_snapshot(welcome_snapshot(steam.as_deref(), &mut AchievementCache::default()));
        self.update_media(crate::capture::media_library(&self.root));
    }

    pub(super) fn open_gallery(&mut self) {
        self.open_hub(View::Gallery(None));
    }
    pub(crate) fn update_media(&mut self, media: Vec<Media>) {
        let selected = if let Some(View::Gallery(group)) = self.hubs.view() {
            self.hubs
                .media(group.as_deref())
                .nth(self.hubs.row)
                .map(|item| item.path.clone())
        } else {
            None
        };
        let control_selected = self
            .hubs
            .media
            .get(self.control_row)
            .map(|item| item.path.clone());
        self.last_capture = media
            .iter()
            .find(|item| !item.video)
            .map(|item| item.path.clone());
        self.hubs.media = media;
        self.scene.invalidate_welcome_cards();
        if let (Some(path), Some(View::Gallery(group))) = (selected, self.hubs.view()) {
            let row = self
                .hubs
                .media(group.as_deref())
                .position(|item| item.path == path)
                .unwrap_or(0);
            self.hubs.row = row;
        }
        if self.control_panel == Some(super::control::Panel::Gallery) {
            self.control_row = control_selected
                .and_then(|path| self.hubs.media.iter().position(|item| item.path == path))
                .unwrap_or(0);
        }
        self.changed();
    }
    pub(crate) fn display_page(&mut self, displays: Vec<Display>) {
        self.hubs.displays = displays;
        self.open_hub(View::Displays);
    }
    pub(crate) fn display_confirm(&mut self, name: String) {
        self.open_hub(View::Confirm(name));
    }
    pub(crate) fn display_reverted(&mut self) {
        if matches!(self.hubs.view(), Some(View::Confirm(_))) {
            self.hub_back();
        }
    }
    fn save_hubs(&mut self) -> bool {
        if let Err(error) = self.hubs.save(&self.root) {
            self.record_notification(&format!("Could not save settings: {error}"));
            return false;
        }
        self.changed();
        true
    }
    fn open_hub(&mut self, view: View) {
        self.notice = None;
        if self.overlay != Overlay::Hubs {
            self.hubs.stack.clear();
        }
        self.hubs.stack.push((view, self.hubs.row));
        self.hubs.row = 0;
        self.hubs.entered = Some(std::time::Instant::now());
        self.overlay = Overlay::Hubs;
        self.changed();
    }
    fn hub_back(&mut self) {
        self.hubs.entered = Some(std::time::Instant::now());
        if let Some((_, row)) = self.hubs.stack.pop() {
            self.hubs.row = row;
        }
        if self.hubs.stack.is_empty() {
            self.overlay = Overlay::None;
        }
        self.changed();
    }
    pub(super) fn media_label(&self, item: &Media) -> String {
        let game = item
            .group
            .strip_prefix("Steam-")
            .and_then(|id| self.library.games.iter().find(|entry| entry.id == id));
        match game {
            Some(game) => format!(
                "{} · {}",
                game.label,
                item.path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .chars()
                    .take(19)
                    .collect::<String>()
            ),
            None => item.label(),
        }
    }

    fn collection_entries<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a Entry> + 'a {
        let ids = self.hubs.collections.get(name);
        self.library
            .games
            .iter()
            .filter(move |entry| ids.is_some_and(|ids| ids.contains(&entry.id)))
    }

    fn row_count(&self, view: &View) -> usize {
        match view {
            View::Gallery(None) => self.hubs.media.len(),
            View::Gallery(Some(group)) => self.hubs.media(Some(group)).count(),
            View::Collection(name) => self.collection_entries(name).count(),
            _ => self.rows(view).len(),
        }
    }

    fn visible_rows(&self, view: &View, first: usize) -> Vec<(String, String)> {
        match view {
            View::Gallery(group) => self
                .hubs
                .media(group.as_deref())
                .skip(first)
                .take(7)
                .map(|item| {
                    (
                        self.media_label(item),
                        if item.video { "Video" } else { "Screenshot" }.into(),
                    )
                })
                .collect(),
            View::Collection(name) => self
                .collection_entries(name)
                .skip(first)
                .take(7)
                .map(|entry| (entry.label.clone(), "Game Hub".into()))
                .collect(),
            _ => self.rows(view).into_iter().skip(first).take(7).collect(),
        }
    }

    fn save_collection(&mut self, entry: Entry) {
        let name = self.search.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let previous = self.hubs.collections.clone();
        self.hubs
            .collections
            .entry(name)
            .or_default()
            .insert(entry.id);
        if self.save_hubs() {
            self.search_keyboard = None;
            self.hub_back();
        } else {
            self.hubs.collections = previous;
        }
    }
    fn achievement_games(&self) -> &[Entry] {
        &self.games[..self.games.len().min(super::HOME_LIMIT)]
    }

    fn next_achievement_game(&self, current: &str) -> Option<String> {
        let games = self.achievement_games();
        let next = games
            .iter()
            .position(|entry| entry.id == current)
            .map_or(0, |i| i + 1);
        games
            .get(next)
            .or_else(|| games.first())
            .map(|entry| entry.id.clone())
    }

    fn welcome_achievement_game(&self) -> Option<&Entry> {
        let games = self.achievement_games();
        games
            .iter()
            .find(|entry| Some(&entry.id) == self.hubs.welcome_achievement.as_ref())
            .or_else(|| games.first())
    }

    fn achievement_progress(&self, entry: &Entry) -> GameProgress {
        entry
            .id
            .parse()
            .ok()
            .and_then(|id| self.hubs.achievements.get(&id).copied())
            .unwrap_or_default()
    }

    pub(super) fn carousel_achievement_progress(&self) -> Option<GameProgress> {
        if self.page != Page::Games {
            return None;
        }
        self.carousel_entry(self.selected())
            .filter(|entry| !entry.id.is_empty())
            .map(|entry| self.achievement_progress(entry))
    }

    pub(super) fn carousel_achievement_rect(layout: Layout) -> Rect {
        let bottom = layout.home_controls_bottom();
        let height = layout.y(170.0);
        Rect(2067.0, bottom - height, 555.0, height)
    }

    pub(super) fn paint_carousel_achievements(
        &self,
        cr: &Context,
        layout: Layout,
        progress: GameProgress,
    ) -> Result<(), cairo::Error> {
        let Rect(x, y, w, h) = Self::carousel_achievement_rect(layout);
        cr.rectangle(x, y, w, h);
        cr.set_source_rgba(
            0.014,
            0.026,
            0.046,
            if self.high_contrast { 0.94 } else { 0.73 },
        );
        cr.fill()?;

        let muted = if self.high_contrast {
            WHITE
        } else {
            (0.65, 0.70, 0.76)
        };
        let icon_size = layout.y(62.0);
        cr.save()?;
        cr.translate(x + 35.0, y + (h - icon_size) / 2.0);
        cr.scale(icon_size / 32.0, icon_size / 32.0);
        cr.set_source_rgb(muted.0, muted.1, muted.2);
        cr.set_line_width(3.0);
        cr.move_to(7.0, 3.0);
        cr.line_to(1.5, 3.0);
        cr.curve_to(1.5, 12.0, 6.0, 17.0, 16.0, 17.0);
        cr.curve_to(26.0, 17.0, 30.5, 12.0, 30.5, 3.0);
        cr.line_to(25.0, 3.0);
        cr.stroke()?;
        cr.move_to(6.0, 0.0);
        cr.line_to(26.0, 0.0);
        cr.curve_to(26.0, 11.0, 23.0, 17.0, 18.0, 19.0);
        cr.curve_to(18.0, 26.0, 20.0, 28.0, 22.0, 30.0);
        cr.line_to(22.0, 32.0);
        cr.line_to(10.0, 32.0);
        cr.line_to(10.0, 30.0);
        cr.curve_to(12.0, 28.0, 14.0, 26.0, 14.0, 19.0);
        cr.curve_to(9.0, 17.0, 6.0, 11.0, 6.0, 0.0);
        cr.close_path();
        cr.fill()?;
        cr.restore()?;

        let percent = progress
            .unlocked
            .zip(progress.total)
            .filter(|&(_, total)| total > 0)
            .map_or_else(
                || "—".into(),
                |(unlocked, total)| {
                    let percent = (100.0 * unlocked.min(total) as f64 / total as f64).round();
                    format!("{percent:.0}%")
                },
            );
        let earned = format!(
            "{}/{}",
            achievement_count(progress.unlocked),
            achievement_count(progress.total),
        );
        for (anchor, align, caption, value) in [
            (x + 132.0, Align::Left, "Progress", percent),
            (x + w - 38.0, Align::Right, "Earned", earned),
        ] {
            label(
                cr,
                caption,
                (anchor, y + layout.y(63.0)),
                layout.y(35.0),
                350,
                muted,
                align,
            );
            label(
                cr,
                &value,
                (anchor, y + layout.y(128.0)),
                layout.y(49.0),
                350,
                WHITE,
                align,
            );
        }
        Ok(())
    }

    fn rows(&self, view: &View) -> Vec<(String, String)> {
        let option = |title: &str| (title.to_owned(), String::new());
        match view {
            View::Game(entry, achievement) => vec![
                option(if self.running_games.contains(&entry.id) {
                    "Continue"
                } else {
                    "Play"
                }),
                (
                    "Captures".into(),
                    self.hubs
                        .media(Some(&format!("Steam-{}", entry.id)))
                        .count()
                        .to_string(),
                ),
                {
                    let game = achievement
                        .as_ref()
                        .and_then(|id| self.achievement_games().iter().find(|game| game.id == *id))
                        .unwrap_or(entry);
                    (
                        game.label.clone(),
                        achievement_counts(self.achievement_progress(game)),
                    )
                },
                option("Add to Collection"),
                (
                    "Performance Preset".into(),
                    ["Display Settings", "Low Latency", "Compatibility"]
                        [self.game_preset(&entry.id) as usize]
                        .into(),
                ),
            ],
            View::Collections(entry) => {
                let mut rows: Vec<_> = self
                    .hubs
                    .collections
                    .iter()
                    .map(|(name, ids)| {
                        (
                            name.clone(),
                            entry.as_ref().map_or_else(
                                || format!("{} games", ids.len()),
                                |entry| {
                                    if ids.contains(&entry.id) {
                                        "Added".into()
                                    } else {
                                        "Add".into()
                                    }
                                },
                            ),
                        )
                    })
                    .collect();
                if entry.is_some() {
                    rows.push(option("New Collection"));
                }
                rows
            }
            View::Collection(_) | View::Gallery(_) => Vec::new(),
            View::Customize => WIDGETS
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    (
                        (*name).into(),
                        if self.hubs.widgets & (1 << i) != 0 {
                            "Shown"
                        } else {
                            "Hidden"
                        }
                        .into(),
                    )
                })
                .chain(std::iter::once((
                    "Background".into(),
                    ["Midnight", "Blue", "Ember"][self.hubs.theme as usize].into(),
                )))
                .collect(),
            View::Displays => self
                .hubs
                .displays
                .iter()
                .map(|d| (d.name.clone(), mode_name(d.current)))
                .collect(),
            View::Modes(display) => {
                let mut rows: Vec<_> = display
                    .modes
                    .iter()
                    .map(|m| {
                        (
                            mode_name(*m),
                            if *m == display.current { "Current" } else { "" }.into(),
                        )
                    })
                    .collect();
                if let Some(vrr) = display.vrr {
                    rows.insert(
                        0,
                        (
                            "Variable Refresh Rate".into(),
                            if vrr { "On" } else { "Off" }.into(),
                        ),
                    );
                }
                rows
            }
            View::Confirm(_) => vec![option("Keep Changes"), option("Restore Previous Mode")],
            View::Name(_) | View::Image(_) => Vec::new(),
        }
    }
    pub(super) fn press_hubs(&mut self, sym: Keysym) -> HomeAction {
        let Some(view) = self.hubs.view().cloned() else {
            return HomeAction::None;
        };
        if let View::Name(entry) = view {
            if sym == Keysym::Escape {
                self.search_keyboard = None;
                self.hub_back();
            } else if self.search_keyboard.is_some() && self.press_search_keyboard(sym).is_some() {
                if self.search_keyboard.is_none() && sym == Keysym::Return {
                    self.save_collection(entry);
                }
            } else if matches!(sym, Keysym::Return | Keysym::KP_Enter) {
                self.save_collection(entry);
            } else {
                if sym == Keysym::BackSpace {
                    self.search.pop();
                } else if let Some(ch) = sym
                    .key_char()
                    .filter(|ch| !ch.is_control() && self.search.chars().count() < 32)
                {
                    self.search.push(ch);
                }
                self.changed();
            }
            return HomeAction::None;
        }
        let count = self.row_count(&view);
        match sym {
            Keysym::Escape | Keysym::Left if matches!(view, View::Confirm(_)) => {
                return HomeAction::FinishDisplay(false)
            }
            Keysym::Escape | Keysym::Left => self.hub_back(),
            Keysym::Up | Keysym::Down => {
                self.hubs.row =
                    bounded(self.hubs.row, if sym == Keysym::Up { -1 } else { 1 }, count);
                self.changed();
            }
            Keysym::Return | Keysym::KP_Enter | Keysym::space | Keysym::Right if count != 0 => {
                return self.activate_hub(view, self.hubs.row.min(count - 1))
            }
            _ => (),
        }
        HomeAction::None
    }
    fn activate_hub(&mut self, view: View, row: usize) -> HomeAction {
        self.notice = None;
        match view {
            View::Game(entry, achievement) => match row {
                0 => {
                    return HomeAction::LaunchGame {
                        id: entry.id,
                        title: entry.label,
                        art: entry.hero,
                    }
                }
                1 => self.open_hub(View::Gallery(Some(format!("Steam-{}", entry.id)))),
                2 => {
                    let next =
                        self.next_achievement_game(achievement.as_deref().unwrap_or(&entry.id));
                    if let Some((View::Game(_, selected), _)) = self.hubs.stack.last_mut() {
                        *selected = next;
                    }
                }
                3 => self.open_hub(View::Collections(Some(entry))),
                _ => {
                    let old = self.game_preset(&entry.id);
                    self.hubs.presets.insert(entry.id.clone(), (old + 1) % 3);
                    if !self.save_hubs() {
                        self.hubs.presets.insert(entry.id, old);
                    }
                }
            },
            View::Collections(entry) => {
                if let Some(name) = self.hubs.collections.keys().nth(row).cloned() {
                    if let Some(entry) = entry {
                        let previous = self.hubs.collections.clone();
                        if let Some(ids) = self.hubs.collections.get_mut(&name) {
                            if !ids.remove(&entry.id) {
                                ids.insert(entry.id);
                            }
                        }
                        if !self.save_hubs() {
                            self.hubs.collections = previous;
                        }
                    } else {
                        self.open_hub(View::Collection(name));
                    }
                } else if let Some(entry) = entry {
                    self.search.clear();
                    self.search_keyboard = Some(super::search_keyboard::SearchKeyboard::default());
                    self.open_hub(View::Name(entry));
                }
            }
            View::Collection(name) => {
                let entry = self.collection_entries(&name).nth(row).cloned();
                if let Some(entry) = entry {
                    self.game_hub(entry);
                }
            }
            View::Gallery(group) => {
                let media = self.hubs.media(group.as_deref()).nth(row).cloned();
                if let Some(media) = media {
                    if media.video {
                        return HomeAction::PlayCapture(media.path);
                    }
                    self.open_hub(View::Image(media));
                }
            }
            View::Customize => {
                let old = (self.hubs.widgets, self.hubs.theme);
                if row < WIDGETS.len() {
                    self.hubs.widgets ^= 1 << row;
                    self.reset_welcome_focus();
                } else {
                    self.hubs.theme = (self.hubs.theme + 1) % 3;
                }
                if !self.save_hubs() {
                    (self.hubs.widgets, self.hubs.theme) = old;
                } else if self.hubs.widgets != old.0 {
                    self.scene.invalidate_welcome_cards();
                }
            }
            View::Displays => {
                if let Some(display) = self.hubs.displays.get(row).cloned() {
                    self.open_hub(View::Modes(display));
                }
            }
            View::Modes(display) => {
                let index = match display.vrr {
                    Some(enabled) if row == 0 => return HomeAction::SetVrr(display.name, !enabled),
                    Some(_) => row - 1,
                    None => row,
                };
                if let Some(mode) = display
                    .modes
                    .get(index)
                    .copied()
                    .filter(|m| *m != display.current)
                {
                    return HomeAction::PreviewDisplay(display.name, mode);
                }
            }
            View::Confirm(_) => return HomeAction::FinishDisplay(row == 0),
            View::Name(_) | View::Image(_) => (),
        }
        self.changed();
        HomeAction::None
    }
    pub(super) fn click_hubs(&mut self, x: f64, y: f64) -> HomeAction {
        let Some(view) = self.hubs.view().cloned() else {
            return HomeAction::None;
        };
        if let View::Name(entry) = view {
            if self.click_search_keyboard(x, y) && self.search_keyboard.is_none() {
                self.save_collection(entry);
            }
            return HomeAction::None;
        }
        if Rect(65.0, 35.0, 115.0, 55.0).contains(x, y) {
            return self.press_hubs(Keysym::Escape);
        }
        let count = self.row_count(&view);
        let first = self.hubs.row.min(count.saturating_sub(1)).saturating_sub(6);
        for (offset, index) in (first..count).take(7).enumerate() {
            if row_rect(offset).contains(x, y) {
                self.hubs.row = index;
                return self.activate_hub(view, index);
            }
        }
        HomeAction::None
    }
    pub(super) fn paint_hubs(&mut self, cr: &Context, layout: Layout) -> Result<(), cairo::Error> {
        let Some(view) = self.hubs.view().cloned() else {
            return Ok(());
        };
        self.paint_warm_gradient(cr, layout)?;
        cr.save()?;
        cr.scale(
            super::visual::DESIGN_WIDTH / super::WIDTH,
            layout.height / super::HEIGHT,
        );
        if matches!(view, View::Customize) && self.hubs.theme != 0 {
            let color = if self.hubs.theme == 1 {
                (0.06, 0.19, 0.4)
            } else {
                (0.34, 0.11, 0.06)
            };
            let glow = cairo::RadialGradient::new(930.0, 450.0, 0.0, 930.0, 450.0, 760.0);
            glow.add_color_stop_rgba(0.0, color.0, color.1, color.2, 0.85);
            glow.add_color_stop_rgba(1.0, color.0, color.1, color.2, 0.0);
            cr.set_source(glow)?;
            cr.paint()?;
        }
        let (title, subtitle) = match &view {
            View::Game(entry, _) => {
                let stats = match self.hubs.playtime.get(&entry.id) {
                    Some(Some(m)) => format!("{} h {} min played on Steam", m / 60, m % 60),
                    Some(None) => "Steam playtime unavailable".into(),
                    None => "Reading Steam playtime…".into(),
                };
                if let Some(art) = entry.hero.as_deref().and_then(|path| self.art(path)) {
                    cr.save()?;
                    super::rounded(cr, 710.0, 230.0, 500.0, 340.0, 20.0);
                    cr.clip();
                    image(cr, &art, (710.0, 230.0, 500.0, 340.0), true)?;
                    cr.restore()?;
                }
                (entry.label.clone(), stats)
            }
            View::Collections(_) => ("Collections".into(), "Choose a collection".into()),
            View::Collection(name) => (name.clone(), "Installed games".into()),
            View::Name(_) => (
                "New Collection".into(),
                "Choose Save on the keyboard to finish".into(),
            ),
            View::Gallery(_) => ("Media Gallery".into(), "Screenshots and recordings".into()),
            View::Image(item) => ("Screenshot".into(), self.media_label(item)),
            View::Customize => (
                "Customize Welcome Hub".into(),
                "Select widgets and background".into(),
            ),
            View::Displays => (
                "Screen and Video".into(),
                "Select a connected display".into(),
            ),
            View::Modes(display) => (display.name.clone(), "Resolution and refresh rate".into()),
            View::Confirm(name) => (
                name.clone(),
                "Keep this mode? Automatic restore after 15 seconds.".into(),
            ),
        };
        label(cr, "‹ Back", (72.0, 76.0), 22.0, 500, GREY, Align::Left);
        clip_label(cr, &title, Rect(72.0, 108.0, 1136.0, 65.0), 43.0, WHITE)?;
        label(cr, &subtitle, (72.0, 198.0), 21.0, 400, GREY, Align::Left);
        if let View::Image(item) = &view {
            if let Some(art) = self.art(&item.path) {
                image(cr, &art, (72.0, 218.0, 1136.0, 460.0), false)?;
            }
            return cr.restore();
        }
        if matches!(view, View::Name(_)) {
            pill(
                cr,
                Rect(72.0, 235.0, 565.0, 55.0),
                if self.search.is_empty() {
                    "Collection name"
                } else {
                    &self.search
                },
                "",
                true,
            )?;
            self.paint_search_keyboard(cr)?;
        } else {
            let count = self.row_count(&view);
            let active = self.hubs.row.min(count.saturating_sub(1));
            let first = active.saturating_sub(6);
            for (offset, (title, value)) in self.visible_rows(&view, first).iter().enumerate() {
                let icon = (matches!(view, View::Game(..)) && first + offset == 2)
                    .then_some(WelcomeCard::Achievements);
                paint_pill(
                    cr,
                    row_rect(offset),
                    title,
                    value,
                    first + offset == active,
                    icon,
                )?;
            }
            if count == 0 {
                label(
                    cr,
                    "No items yet",
                    (72.0, 270.0),
                    23.0,
                    400,
                    GREY,
                    Align::Left,
                );
            }
            if let View::Gallery(group) = view {
                let preview = self
                    .hubs
                    .media(group.as_deref())
                    .nth(active)
                    .and_then(Media::preview);
                if let Some(path) = preview {
                    if let Some(art) = self.art(&path) {
                        image(cr, &art, (710.0, 230.0, 490.0, 345.0), false)?;
                    }
                }
            }
        }
        if let Some(notice) = &self.notice {
            pill(cr, Rect(72.0, 655.0, 1136.0, 48.0), notice, "", false)?;
        }
        cr.restore()
    }
}
fn row_rect(index: usize) -> Rect {
    Rect(72.0, 230.0 + index as f64 * 60.0, 585.0, 52.0)
}
fn clip_label(
    cr: &Context,
    text: &str,
    rect: Rect,
    size: f64,
    color: (f64, f64, f64),
) -> Result<(), cairo::Error> {
    let Rect(x, y, w, h) = rect;
    cr.save()?;
    cr.rectangle(x, y, w, h);
    cr.clip();
    label(cr, text, (x, y + h * 0.74), size, 600, color, Align::Left);
    cr.restore()
}
fn achievement_count(value: Option<usize>) -> String {
    value.map_or_else(|| "—".into(), |n| n.to_string())
}

fn achievement_counts(progress: GameProgress) -> String {
    format!(
        "{} unlocked · {} total",
        achievement_count(progress.unlocked),
        achievement_count(progress.total)
    )
}

fn pill(
    cr: &Context,
    rect: Rect,
    title: &str,
    value: &str,
    active: bool,
) -> Result<(), cairo::Error> {
    paint_pill(cr, rect, title, value, active, None)
}

fn paint_pill(
    cr: &Context,
    rect: Rect,
    title: &str,
    value: &str,
    active: bool,
    icon: Option<WelcomeCard>,
) -> Result<(), cairo::Error> {
    let Rect(x, y, w, h) = rect;
    if active {
        super::focus_sheen::mark(cr, rect, 14.);
    }
    let foreground = if active { (0.07, 0.10, 0.15) } else { WHITE };
    let color = if active {
        (0.93, 0.95, 1.0, 1.0)
    } else {
        (0.13, 0.17, 0.22, 0.93)
    };
    super::rounded(cr, x, y, w, h, 14.0);
    cr.set_source_rgba(color.0, color.1, color.2, color.3);
    cr.fill()?;
    let mut inset = 18.0;
    if let Some(icon) = icon {
        let (r, g, b) = if active { foreground } else { icon.accent() };
        cr.set_source_rgb(r, g, b);
        paint_card_icon(cr, icon, x + 14.0, y + (h - 28.0) / 2.0, 28.0)?;
        inset += 32.0;
    }
    clip_label(
        cr,
        title,
        Rect(
            x + inset,
            y,
            w - inset - if value.is_empty() { 18.0 } else { 204.0 },
            h,
        ),
        22.0,
        foreground,
    )?;
    label(
        cr,
        value,
        (x + w - 18.0, y + h * 0.74),
        18.0,
        500,
        if active { foreground } else { GREY },
        Align::Right,
    );
    Ok(())
}

impl Home {
    pub(crate) fn refresh_displays(&mut self, displays: Vec<Display>) {
        if let Some((View::Modes(current), _)) = self.hubs.stack.last_mut() {
            if let Some(display) = displays.iter().find(|display| display.name == current.name) {
                *current = display.clone();
            }
        }
        self.hubs.displays = displays;
        self.changed();
    }
    pub(crate) fn recording_status(&mut self, manual: bool, replay: bool) {
        let message = if manual && !self.recording_manual {
            self.status.show_capture(super::CaptureNotice::RecordingStarted);
            Some("Recording started")
        } else if replay && !self.recording_replay {
            Some("Replay buffer enabled")
        } else if self.recording_manual && !manual {
            Some("Recording stopped")
        } else if self.recording_replay && !replay {
            Some("Replay buffer disabled")
        } else {
            None
        };
        self.recording_manual = manual;
        self.recording_replay = replay;
        if let Some(message) = message {
            self.record_notification(message);
        }
        self.changed();
    }
    pub(crate) fn recording_saving(&mut self) {
        self.status.show_capture(super::CaptureNotice::RecordingSaving);
    }
    pub(crate) fn media_saved(&mut self, path: PathBuf) {
        self.status.show_capture(super::CaptureNotice::RecordingSaved);
        self.record_notification(&format!(
            "Recording saved · {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    pub(crate) fn recording_error(&mut self, error: String) {
        self.status.show_capture(super::CaptureNotice::RecordingFailed);
        self.control_error(&error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn root() -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "ps5-wc-hubs-{}-{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }
    #[test]
    fn steam_snapshot_reads_timestamp_accounts_and_deduplicates_downloads() {
        let root = root();
        fs::create_dir_all(root.join("config")).unwrap();
        fs::create_dir_all(root.join("userdata/1/config")).unwrap();
        fs::create_dir_all(root.join("steamapps/downloading/42")).unwrap();
        fs::write(
            root.join("config/loginusers.vdf"),
            "\"users\"\n{\n\"76561197960265729\"\n{\n\"timestamp\" \"123\"\n}\n}\n",
        )
        .unwrap();
        fs::write(
            root.join("userdata/1/config/localconfig.vdf"),
            "\"apps\"\n{\n\"42\"\n{\n\"LastPlayed\" \"456\"\n\"Playtime\" \"125\"\n}\n}\n",
        )
        .unwrap();
        fs::write(
            root.join("steamapps/appmanifest_42.acf"),
            "\"BytesToDownload\" \"2000\"\n\"BytesDownloaded\" \"900\"\n",
        )
        .unwrap();
        assert_eq!(
            welcome_snapshot(Some(&root), &mut AchievementCache::default()).recent,
            Some(("42".into(), 125))
        );
        assert_eq!(steam_minutes(&root, "42"), Some(125));
        assert_eq!(
            downloads(&root),
            SteamDownloads {
                count: 1,
                bytes: 2000,
                received: 900
            }
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn collections_and_preferences_survive_restart() {
        let root = root();
        let mut hubs = Hubs::load(&root);
        hubs.collections.insert(
            "Couch co-op 🎮".into(),
            ["42".to_owned(), "1030300".to_owned()].into(),
        );
        hubs.collections
            .insert("Empty collection".into(), BTreeSet::new());
        hubs.presets.insert("42".into(), 2);
        hubs.widgets = 5;
        hubs.theme = 2;
        hubs.save(&root).unwrap();
        let read = Hubs::load(&root);
        assert_eq!(read.collections, hubs.collections);
        assert_eq!(read.presets, hubs.presets);

        assert_eq!((read.widgets, read.theme), (5, 2));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn malformed_settings_keep_values_in_range() {
        let root = root();
        fs::create_dir_all(root.join("state")).unwrap();
        fs::write(
            root.join("state/hubs.conf"),
            "welcome\t1\t255\t255\npreset\t42\t255\ncollection\tTest\t42\t../bad\n",
        )
        .unwrap();
        let hubs = Hubs::load(&root);
        assert_eq!((hubs.widgets, hubs.theme), (31, 2));
        assert_eq!(hubs.preset("42"), 2);
        assert_eq!(hubs.collections["Test"].len(), 1);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn steam_registry_parser_handles_quoted_braces_and_repeated_app_ids() {
        let data = "\"Unrelated\"\n{\n\"42\"\n{\n\"noise\" \"{still quoted}\"\n}\n}\n\"Software\"\n{\n\"Valve\"\n{\n\"Steam\"\n{\n\"apps\"\n{\n\"42\"\n{\n\"Playtime\" \"125\"\n}\n}\n}\n}\n}\n";
        let apps = section(data, "apps").unwrap();
        assert!(section(apps, "42").unwrap().contains("125"));
    }
    #[test]
    fn leaving_hub_restores_library_selection_and_scroll() {
        let mut home = Home::new();
        home.library.open = true;
        home.library.selected = 9;
        home.library.offset = 1024.0;
        home.open_collections();
        assert_eq!(home.overlay, Overlay::Hubs);
        home.press_hubs(Keysym::Escape);
        assert_eq!(home.overlay, Overlay::None);
        assert!(home.library.open);
        assert_eq!(home.library.selected, 9);
        assert_eq!(home.library.offset, 1024.0);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WelcomeCard {
    Recent,
    Downloads,
    Controller,
    Achievements,
    Captures,
    Customize,
}

impl WelcomeCard {
    fn title(self) -> &'static str {
        match self {
            Self::Recent => "Recently played",
            Self::Downloads => "Steam downloads",
            Self::Controller => "Controller",
            Self::Achievements => "Steam Achievements",
            Self::Captures => "Media Gallery",
            Self::Customize => "Customize Hub",
        }
    }

    fn accent(self) -> (f64, f64, f64) {
        match self {
            Self::Recent => (0.39, 0.81, 0.86),
            Self::Downloads => (0.44, 0.62, 1.0),
            Self::Controller => (0.49, 0.87, 0.72),
            Self::Achievements => (0.95, 0.77, 0.43),
            Self::Captures => (0.84, 0.62, 0.87),
            Self::Customize => (0.89, 0.74, 0.51),
        }
    }
}

fn welcome_rect(layout: Layout, index: usize, count: usize) -> Rect {
    let column = index % 3;
    let tall = [404.0, 268.0, 268.0][column];
    let has_lower_card = column + 3 < count;
    let (top, height) = if index < 3 {
        (885.0, if has_lower_card { tall } else { 400.0 })
    } else {
        (885.0 + tall + 34.0, 755.0 - tall)
    };
    Rect(
        248.0 + 805.0 * column as f64,
        layout.y(top - super::visual::HOME_CONTENT_LIFT),
        770.0,
        layout.y(height),
    )
}

fn paint_card_icon(
    cr: &Context,
    card: WelcomeCard,
    x: f64,
    y: f64,
    size: f64,
) -> Result<(), cairo::Error> {
    cr.save()?;
    cr.translate(x, y);
    cr.scale(size / 32.0, size / 32.0);
    cr.new_path();
    cr.set_line_width(2.2);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    match card {
        WelcomeCard::Recent => {
            cr.arc(16.0, 16.0, 11.0, 0.0, std::f64::consts::TAU);
            cr.move_to(16.0, 9.0);
            cr.line_to(16.0, 16.0);
            cr.line_to(21.0, 19.0);
        }
        WelcomeCard::Downloads => {
            cr.move_to(16.0, 5.0);
            cr.line_to(16.0, 21.0);
            cr.move_to(10.0, 15.0);
            cr.line_to(16.0, 21.0);
            cr.line_to(22.0, 15.0);
            cr.move_to(6.0, 22.0);
            cr.line_to(6.0, 27.0);
            cr.line_to(26.0, 27.0);
            cr.line_to(26.0, 22.0);
        }
        WelcomeCard::Controller => {
            cr.move_to(9.0, 10.0);
            cr.curve_to(5.0, 10.0, 3.0, 19.0, 4.0, 23.0);
            cr.curve_to(5.0, 27.0, 9.0, 24.0, 12.0, 21.0);
            cr.line_to(20.0, 21.0);
            cr.curve_to(23.0, 24.0, 27.0, 27.0, 28.0, 23.0);
            cr.curve_to(29.0, 19.0, 27.0, 10.0, 23.0, 10.0);
            cr.close_path();
            cr.move_to(8.0, 15.0);
            cr.line_to(14.0, 15.0);
            cr.move_to(11.0, 12.0);
            cr.line_to(11.0, 18.0);
            cr.new_sub_path();
            cr.arc(22.0, 15.0, 1.0, 0.0, std::f64::consts::TAU);
        }
        WelcomeCard::Achievements => {
            cr.move_to(9.0, 5.0);
            cr.line_to(23.0, 5.0);
            cr.line_to(22.0, 13.0);
            cr.curve_to(22.0, 18.0, 10.0, 18.0, 10.0, 13.0);
            cr.close_path();
            cr.move_to(9.0, 7.0);
            cr.line_to(4.0, 7.0);
            cr.curve_to(4.0, 12.0, 6.0, 14.0, 10.0, 14.0);
            cr.move_to(23.0, 7.0);
            cr.line_to(28.0, 7.0);
            cr.curve_to(28.0, 12.0, 26.0, 14.0, 22.0, 14.0);
            cr.move_to(16.0, 17.0);
            cr.line_to(16.0, 26.0);
            cr.move_to(10.0, 26.0);
            cr.line_to(22.0, 26.0);
        }
        WelcomeCard::Captures => {
            super::rounded(cr, 5.0, 6.0, 22.0, 20.0, 3.0);
            cr.move_to(6.0, 22.0);
            cr.line_to(12.0, 15.0);
            cr.line_to(16.0, 19.0);
            cr.line_to(21.0, 14.0);
            cr.line_to(26.0, 19.0);
            cr.new_sub_path();
            cr.arc(12.0, 11.0, 1.0, 0.0, std::f64::consts::TAU);
        }
        WelcomeCard::Customize => {
            for (row, stop) in [(8.0, 11.0), (16.0, 21.0), (24.0, 15.0)] {
                cr.move_to(5.0, row);
                cr.line_to(27.0, row);
                cr.move_to(stop, row - 3.0);
                cr.line_to(stop, row + 3.0);
            }
        }
    }
    cr.stroke()?;
    cr.restore()
}

impl Home {
    pub(super) fn welcome_selected(&self) -> bool {
        self.page == super::Page::Games
            && !self.library.open
            && self.game == 0
            && matches!(self.overlay, Overlay::None | Overlay::Control)
    }

    pub(super) fn reset_welcome_focus(&mut self) {
        self.hubs.welcome_focus = None;
    }

    fn welcome_cards(&self) -> impl Iterator<Item = WelcomeCard> + '_ {
        [
            (Some(4), WelcomeCard::Recent),
            (Some(2), WelcomeCard::Downloads),
            (Some(0), WelcomeCard::Controller),
            (None, WelcomeCard::Customize),
            (Some(1), WelcomeCard::Achievements),
            (Some(3), WelcomeCard::Captures),
        ]
        .into_iter()
        .filter(|(bit, _)| bit.is_none_or(|bit| self.hubs.widgets & (1 << bit) != 0))
        .map(|(_, card)| card)
    }

    pub(super) fn press_welcome(&mut self, sym: Keysym) -> Option<HomeAction> {
        if !self.welcome_selected() || self.overlay != Overlay::None {
            return None;
        }
        if sym == Keysym::Menu {
            self.customize_welcome();
            return Some(HomeAction::None);
        }
        let confirm = matches!(sym, Keysym::Return | Keysym::KP_Enter | Keysym::space);
        let count = self.welcome_cards().count();
        match (self.hubs.welcome_focus, sym) {
            (None, Keysym::Down) => self.hubs.welcome_focus = Some(0),
            (None, _) if confirm => self.hubs.welcome_focus = Some(0),
            (Some(index), _) if confirm => return Some(self.activate_welcome_card(index)),
            (Some(index), Keysym::Left) if index % 3 > 0 => {
                self.hubs.welcome_focus = Some(index - 1)
            }
            (Some(index), Keysym::Right) if index % 3 < 2 && index + 1 < count => {
                self.hubs.welcome_focus = Some(index + 1)
            }
            (Some(index), Keysym::Down) if index < 3 && count > 3 => {
                self.hubs.welcome_focus = Some((index + 3).min(count - 1))
            }
            (Some(index), Keysym::Up) => self.hubs.welcome_focus = index.checked_sub(3),
            (Some(_), Keysym::Escape) => self.reset_welcome_focus(),
            (Some(_), Keysym::Left | Keysym::Right | Keysym::Down) => {
                return Some(HomeAction::None)
            }
            _ => return None,
        }
        self.changed();
        Some(HomeAction::None)
    }

    fn activate_welcome_card(&mut self, index: usize) -> HomeAction {
        let card = self.welcome_cards().nth(index);
        match card {
            Some(WelcomeCard::Recent) => {
                let entry = self.hubs.recent.as_ref().and_then(|(id, _)| {
                    self.library
                        .games
                        .iter()
                        .find(|entry| &entry.id == id)
                        .cloned()
                });
                if let Some(entry) = entry {
                    self.game_hub(entry);
                } else {
                    return HomeAction::SteamPage("steam://open/games".into());
                }
            }
            Some(WelcomeCard::Downloads) => {
                return HomeAction::SteamPage("steam://open/downloads".into())
            }
            Some(WelcomeCard::Achievements) => {
                let current = self
                    .welcome_achievement_game()
                    .map_or("", |entry| entry.id.as_str());
                self.hubs.welcome_achievement = self.next_achievement_game(current);
                self.scene.invalidate_welcome_cards();
                self.changed();
            }
            Some(WelcomeCard::Captures) => self.open_gallery(),
            Some(WelcomeCard::Customize) => self.customize_welcome(),
            _ => (),
        }
        HomeAction::None
    }

    pub(super) fn click_welcome(&mut self, layout: Layout, x: f64, y: f64) -> Option<HomeAction> {
        if !self.welcome_selected() {
            return None;
        }
        let count = self.welcome_cards().count();
        let index = (0..count).find(|&index| welcome_rect(layout, index, count).contains(x, y))?;
        self.hubs.welcome_focus = Some(index);
        self.changed();
        Some(self.activate_welcome_card(index))
    }

    pub(super) fn welcome_theme(&self) -> u64 {
        u64::from(self.hubs.theme)
    }

    pub(super) fn paint_welcome_tile(&self, cr: &Context, rect: Rect) -> Result<(), cairo::Error> {
        let Rect(x, y, size, _) = rect;
        paint_hub_panel(cr, rect, 34.)?;
        cr.save()?;
        cr.translate(x, y);
        cr.scale(size / 100.0, size / 100.0);
        cr.set_line_width(1.65);
        for (glyph, cx, cy, rotation) in [
            ('□', 38.0, 43.0, 0.0),
            ('△', 59.0, 39.5, -0.27),
            ('×', 38.0, 61.5, 0.0),
            ('○', 56.3, 61.5, 0.0),
        ] {
            cr.save()?;
            cr.translate(cx, cy);
            cr.rotate(rotation);
            super::rounded(cr, -8.0, -8.0, 16.0, 16.0, 0.5);
            cr.set_source_rgb(0.94, 0.94, 0.93);
            cr.fill()?;
            cr.set_source_rgb(0.12, 0.13, 0.14);
            match glyph {
                '□' => cr.rectangle(-4.85, -4.85, 9.7, 9.7),
                '△' => {
                    cr.move_to(0.0, -5.35);
                    cr.line_to(5.3, 4.5);
                    cr.line_to(-5.3, 4.5);
                    cr.close_path();
                }
                '×' => {
                    cr.move_to(-5.0, -5.0);
                    cr.line_to(5.0, 5.0);
                    cr.move_to(5.0, -5.0);
                    cr.line_to(-5.0, 5.0);
                }
                _ => cr.arc(0.0, 0.0, 5.25, 0.0, std::f64::consts::TAU),
            }
            cr.stroke()?;
            cr.restore()?;
        }
        cr.restore()
    }

    pub(super) fn welcome_wallpaper_path(&self) -> Option<PathBuf> {
        (self.hubs.theme == 0).then(|| self.hubs.wallpaper.clone())
    }

    pub(super) fn welcome_wallpaper(&mut self) -> Option<cairo::ImageSurface> {
        self.welcome_wallpaper_path()
            .and_then(|path| self.art(&path))
    }

    pub(super) fn paint_welcome_backdrop(
        &self,
        cr: &Context,
        layout: Layout,
        wallpaper: Option<&cairo::ImageSurface>,
    ) -> Result<(), cairo::Error> {
        if let Some(wallpaper) = wallpaper {
            return image(
                cr,
                wallpaper,
                (0.0, 0.0, super::visual::DESIGN_WIDTH, layout.height),
                true,
            );
        }

        let (light, edge) = match self.hubs.theme {
            1 => ((0.06, 0.29, 0.76), (0.32, 0.72, 1.0)),
            2 => ((0.47, 0.14, 0.20), (1.0, 0.53, 0.30)),
            _ => ((0.10, 0.21, 0.62), (0.34, 0.64, 0.94)),
        };
        cr.set_source_rgb(0.020, 0.026, 0.054);
        cr.paint()?;
        let glow = cairo::RadialGradient::new(
            2210.0,
            layout.y(520.0),
            0.0,
            2210.0,
            layout.y(520.0),
            1650.0,
        );
        glow.add_color_stop_rgba(0.0, light.0, light.1, light.2, 0.88);
        glow.add_color_stop_rgba(0.55, light.0, light.1, light.2, 0.30);
        glow.add_color_stop_rgba(1.0, light.0, light.1, light.2, 0.0);
        cr.set_source(glow)?;
        cr.paint()?;

        // Contours are rendered once per theme and output size.
        for band in 0..8 {
            let offset = f64::from(band) * 42.0;
            cr.move_to(-150.0, layout.y(1240.0 + offset));
            cr.curve_to(
                630.0,
                layout.y(315.0 + offset),
                1060.0,
                layout.y(1270.0 + offset),
                1660.0,
                layout.y(695.0 + offset),
            );
            cr.curve_to(
                2210.0,
                layout.y(170.0 + offset),
                2410.0,
                layout.y(995.0 + offset),
                3020.0,
                layout.y(290.0 + offset),
            );
            let tint = cairo::LinearGradient::new(0.0, 0.0, 2880.0, 0.0);
            tint.add_color_stop_rgba(0.0, 0.44, 0.34, 0.78, 0.02);
            tint.add_color_stop_rgba(0.46, 0.48, 0.39, 0.85, 0.09);
            tint.add_color_stop_rgba(
                0.79,
                edge.0,
                edge.1,
                edge.2,
                if band % 3 == 0 { 0.27 } else { 0.12 },
            );
            tint.add_color_stop_rgba(1.0, edge.0, edge.1, edge.2, 0.06);
            cr.set_source(tint)?;
            cr.set_line_width(if band % 3 == 0 { 5.0 } else { 2.5 });
            cr.stroke()?;
        }
        Ok(())
    }

    fn recent_artwork(&self) -> Option<&std::path::Path> {
        let (id, _) = self.hubs.recent.as_ref()?;
        let entry = self.library.games.iter().find(|entry| &entry.id == id)?;
        entry.hero.as_deref().or(entry.image.as_deref())
    }

    pub(super) fn welcome_uses_art(&self, path: &std::path::Path) -> bool {
        self.last_capture.as_deref() == Some(path)
            || self.welcome_achievement_game().and_then(|game| game.logo.as_deref()) == Some(path)
            || self.recent_artwork() == Some(path)
    }

    pub(super) fn welcome_focus_rect(&self, layout: Layout) -> Option<(usize, Rect)> {
        let index = self.hubs.welcome_focus?;
        let count = self.welcome_cards().count();
        (index < count).then(|| (index, welcome_rect(layout, index, count)))
    }

    pub(super) fn paint_welcome_focus(&self, cr: &Context, rect: Rect) -> Result<(), cairo::Error> {
        let Rect(x, y, w, h) = rect;
        super::focus_sheen::mark(cr, rect, 25.);
        self.focus_ring(cr, Rect(x - 5., y - 5., w + 10., h + 10.), 30., 4., 1.)
    }

    pub(super) fn paint_welcome_cards(
        &mut self,
        cr: &Context,
        layout: Layout,
    ) -> Result<(), cairo::Error> {
        let cards: Vec<_> = self.welcome_cards().collect();
        let count = cards.len();
        for (index, card) in cards.into_iter().enumerate() {
            let Rect(x, y, w, h) = welcome_rect(layout, index, count);
            let accent = card.accent();
            let artwork = match card {
                WelcomeCard::Recent => self.recent_artwork().map(PathBuf::from),
                WelcomeCard::Captures => self.last_capture.clone(),
                _ => None,
            };
            let art = artwork.as_deref().and_then(|path| self.art(path));
            cr.save()?;
            super::rounded(cr, x, y, w, h, 24.0);
            cr.clip();
            let panel = cairo::LinearGradient::new(x, y, x + w * 0.65, y + h);
            panel.add_color_stop_rgb(0.0, 0.112, 0.124, 0.158);
            panel.add_color_stop_rgb(1.0, 0.072, 0.086, 0.115);
            cr.set_source(panel)?;
            cr.paint()?;
            if let Some(art) = &art {
                image(cr, art, (x, y, w, h), true)?;
                let shade = cairo::LinearGradient::new(x, y, x, y + h);
                shade.add_color_stop_rgba(0.0, 0.026, 0.035, 0.054, 0.80);
                shade.add_color_stop_rgba(0.40, 0.026, 0.035, 0.054, 0.20);
                shade.add_color_stop_rgba(1.0, 0.026, 0.035, 0.054, 0.98);
                cr.set_source(shade)?;
                cr.paint()?;
            } else if card != WelcomeCard::Achievements && h >= layout.y(325.0) {
                let size = layout.y(235.0);
                let right = x + w - size * 0.86;
                let top = y + h * 0.27;
                cr.set_source_rgba(accent.0, accent.1, accent.2, 0.16);
                paint_card_icon(cr, card, right, top, size)?;
            }
            cr.restore()?;
            let icon_size = layout.y(40.0);
            cr.set_source_rgb(accent.0, accent.1, accent.2);
            paint_card_icon(cr, card, x + 32.0, y + layout.y(31.0), icon_size)?;
            label(
                cr,
                card.title(),
                (x + 48.0 + icon_size, y + layout.y(63.0)),
                layout.y(34.0),
                680,
                WHITE,
                Align::Left,
            );

            let (value, note, progress) = match card {
                WelcomeCard::Recent => {
                    if let Some((id, minutes)) = &self.hubs.recent {
                        let name = self
                            .library
                            .games
                            .iter()
                            .find(|entry| &entry.id == id)
                            .map_or_else(|| format!("Steam app {id}"), |entry| entry.label.clone());
                        (
                            name,
                            format!("{} h {} min on Steam", minutes / 60, minutes % 60),
                            None,
                        )
                    } else {
                        (
                            "No recent Steam activity".into(),
                            "Open Steam library".into(),
                            None,
                        )
                    }
                }
                WelcomeCard::Downloads => match &self.hubs.downloads {
                    Some(stats) if stats.count > 0 => (
                        format!("{} pending", stats.count),
                        if stats.bytes == 0 {
                            "Waiting to download".into()
                        } else {
                            let (unit, divisor) = if stats.bytes >= 1_073_741_824 {
                                ("GiB", 1_073_741_824.0)
                            } else if stats.bytes >= 1_048_576 {
                                ("MiB", 1_048_576.0)
                            } else {
                                ("KiB", 1024.0)
                            };
                            format!(
                                "{:.1} of {:.1} {unit} downloaded",
                                stats.received as f64 / divisor,
                                stats.bytes as f64 / divisor
                            )
                        },
                        (stats.bytes != 0).then(|| stats.received as f64 / stats.bytes as f64),
                    ),
                    Some(_) => ("Up to date".into(), "Open Steam Downloads".into(), None),
                    None => ("Steam unavailable".into(), String::new(), None),
                },
                WelcomeCard::Controller => (
                    self.status.battery.map_or_else(
                        || {
                            if self.status.controller {
                                "Connected"
                            } else {
                                "Disconnected"
                            }
                            .into()
                        },
                        |level| format!("{level}%"),
                    ),
                    "Battery level".into(),
                    self.status.battery.map(|level| f64::from(level) / 100.0),
                ),
                WelcomeCard::Achievements => {
                    self.paint_achievement_card(cr, layout, Rect(x, y, w, h))?;
                    continue;
                }
                WelcomeCard::Captures => (
                    format!("{} captures", self.hubs.media.len()),
                    "Screenshots and recordings".into(),
                    None,
                ),
                WelcomeCard::Customize => (
                    "Widgets and themes".into(),
                    "Choose what appears on this dashboard".into(),
                    None,
                ),
            };
            let is_controller = card == WelcomeCard::Controller;
            let trailing_space = if is_controller { layout.y(190.0) } else { 0.0 };
            clip_label(
                cr,
                &value,
                Rect(
                    x + 34.0,
                    y + h - layout.y(153.0),
                    w - 68.0 - trailing_space,
                    layout.y(77.0),
                ),
                layout.y(if is_controller { 48.0 } else { 52.0 }),
                WHITE,
            )?;
            clip_label(
                cr,
                &note,
                Rect(
                    x + 34.0,
                    y + h - layout.y(79.0),
                    w - 68.0 - trailing_space,
                    layout.y(41.0),
                ),
                layout.y(27.0),
                (0.77, 0.80, 0.86),
            )?;

            if is_controller {
                let radius = layout.y(55.0);
                let center_x = x + w - layout.y(100.0);
                let center_y = y + h * 0.55;
                let start = -std::f64::consts::FRAC_PI_2;
                cr.set_line_width(layout.y(6.0));
                cr.set_source_rgb(0.23, 0.27, 0.32);
                cr.new_sub_path();
                cr.arc(center_x, center_y, radius, 0.0, std::f64::consts::TAU);
                cr.stroke()?;
                if let Some(level) = progress {
                    cr.set_source_rgb(accent.0, accent.1, accent.2);
                    cr.arc(
                        center_x,
                        center_y,
                        radius,
                        start,
                        start + std::f64::consts::TAU * level,
                    );
                    cr.stroke()?;
                }
                cr.set_source_rgb(0.86, 0.89, 0.94);
                let size = layout.y(53.0);
                paint_card_icon(cr, card, center_x - size / 2.0, center_y - size / 2.0, size)?;
            } else if let Some(progress) = progress {
                paint_card_progress(cr, layout, Rect(x, y, w, h), Some(progress), accent)?;
            }
        }
        Ok(())
    }

    fn paint_achievement_card(
        &mut self,
        cr: &Context,
        layout: Layout,
        rect: Rect,
    ) -> Result<(), cairo::Error> {
        let Rect(x, y, w, h) = rect;
        let game = self.welcome_achievement_game();
        let title = game.map_or_else(|| "No Steam games".into(), |entry| entry.label.clone());
        let logo = game.and_then(|entry| entry.logo.clone());
        let stats = game.map_or_else(GameProgress::default, |entry| {
            self.achievement_progress(entry)
        });
        let green = (0.39, 0.88, 0.58);
        let content_top = y + layout.y(78.0);
        let content_bottom = y + h - layout.y(45.0);
        let half = (content_bottom - content_top) / 2.0;
        let split = content_top + half;
        let stats_center = split + half / 2.0;
        let count_size = (half * 0.49).min(layout.y(74.0));
        let caption_size = (half * 0.25).min(layout.y(34.0));
        let count_baseline = stats_center + count_size * 0.37 - caption_size * 0.69;
        let caption_baseline = count_baseline + caption_size * 1.30;

        let logo_top = content_top;
        let logo_bottom = split - layout.y(8.0);
        let logo_center = (logo_top + logo_bottom) / 2.0;
        if let Some(logo) = logo.as_deref().and_then(|path| self.art(path)) {
            let (iw, ih) = (f64::from(logo.width()), f64::from(logo.height()));
            let scale = ((w - 104.0) / iw).min((logo_bottom - logo_top) / ih);
            let (width, height) = (iw * scale, ih * scale);
            image(
                cr,
                &logo,
                (
                    x + (w - width) / 2.0,
                    logo_center - height / 2.0,
                    width,
                    height,
                ),
                false,
            )?;
        } else {
            let title_size = layout.y(46.0);
            cr.save()?;
            cr.rectangle(x + 34.0, logo_top, w - 68.0, logo_bottom - logo_top);
            cr.clip();
            label(
                cr,
                &title,
                (x + w / 2.0, logo_center + title_size * 0.33),
                title_size,
                600,
                WHITE,
                Align::Center,
            );
            cr.restore()?;
        }

        let divider_height = count_size * 0.74 + caption_size * 1.40;
        cr.rectangle(
            x + w / 2.0 - 1.0,
            stats_center - divider_height / 2.0,
            2.0,
            divider_height,
        );
        cr.set_source_rgba(0.78, 0.82, 0.88, 0.18);
        cr.fill()?;

        for (center, value, caption, color) in [
            (x + w * 0.27, stats.unlocked, "Unlocked", green),
            (x + w * 0.73, stats.total, "Total", WHITE),
        ] {
            label(
                cr,
                &achievement_count(value),
                (center, count_baseline),
                count_size,
                700,
                color,
                Align::Center,
            );
            label(
                cr,
                caption,
                (center, caption_baseline),
                caption_size,
                500,
                (0.77, 0.80, 0.86),
                Align::Center,
            );
        }

        let progress = stats
            .unlocked
            .zip(stats.total)
            .filter(|&(_, total)| total > 0)
            .map(|(unlocked, total)| unlocked as f64 / total as f64);
        paint_card_progress(cr, layout, rect, progress, green)
    }
}

fn paint_card_progress(
    cr: &Context,
    layout: Layout,
    Rect(x, y, w, h): Rect,
    progress: Option<f64>,
    accent: (f64, f64, f64),
) -> Result<(), cairo::Error> {
    let left = x + 34.0;
    let top = y + h - layout.y(26.0);
    let width = w - 68.0;
    let height = layout.y(5.0);
    cr.rectangle(left, top, width, height);
    cr.set_source_rgb(0.23, 0.28, 0.36);
    cr.fill()?;
    if let Some(progress) = progress {
        cr.rectangle(left, top, width * progress.clamp(0.0, 1.0), height);
        cr.set_source_rgb(accent.0, accent.1, accent.2);
        cr.fill()?;
    }
    Ok(())
}
