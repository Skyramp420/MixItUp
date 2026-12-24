// Čítanie a zápis nastavení headsetu pre UI. Protokol je v controls.rs, USB v headset.rs.
use crate::controls::{self, Caps, Change, Model, Settings};
use crate::{config, headset};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

/// jeden príkaz naraz, aby sa nepomiešalo "nastav" a "ulož"
static LOCK: Mutex<()> = Mutex::new(());

/// Čo headset nevie povedať (LED, auto-vypnutie), si pamätáme; a stav pred prvou zmenou, aby sa dal vrátiť.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Memory {
    last: Settings,
    original: Option<Settings>,
}

type Store = BTreeMap<String, Memory>;

fn store_path() -> std::path::PathBuf { config::data_dir().join("headset.json") }

fn load() -> Store {
    std::fs::read_to_string(store_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(s: &Store) -> Result<(), String> {
    std::fs::create_dir_all(config::data_dir()).map_err(|e| e.to_string())?;
    let tmp = store_path().with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(s).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, store_path()).map_err(|e| e.to_string())
}

fn key(pid: u16) -> String { format!("{pid:04x}") }

#[derive(Serialize)]
pub struct View {
    /// poznáme príkazy tohto modelu
    supported: bool,
    /// hodnoty sú prečítané z headsetu, nie len zapamätané
    read: bool,
    caps: Option<Caps>,
    values: Settings,
    can_restore: bool,
}

fn read(c: &headset::Control, m: Model) -> Result<Option<Settings>, String> {
    if !m.readable() { return Ok(None); }
    c.ask(&controls::REQ_SETTINGS, Duration::from_millis(700), |r| controls::parse_settings(m, r))
}

fn write(c: &headset::Control, m: Model, change: &Change) -> Result<(), String> {
    for p in controls::packets(m, change)? {
        c.send(&p)?;
        std::thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

fn view(m: Model, read: bool, mem: &Memory) -> View {
    View { supported: true, read, caps: Some(m.caps()), values: mem.last.clone(), can_restore: mem.original.is_some() }
}

pub fn get() -> Result<View, String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let c = headset::open_control()?;
    let Some(m) = controls::model(c.pid) else {
        return Ok(View { supported: false, read: false, caps: None, values: Settings::default(), can_restore: false });
    };
    let mut store = load();
    let mem = store.entry(key(c.pid)).or_default();
    let now = read(&c, m)?;
    if let Some(r) = &now { mem.last.overlay(r); }
    Ok(view(m, now.is_some(), mem))
}

/// Nastaví, uloží v headsete a (ak to model vie) prečíta späť, či sa to naozaj zmenilo.
fn set_all(changes: impl FnOnce(&Memory) -> Vec<Change>) -> Result<View, String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let c = headset::open_control()?;
    let m = controls::model(c.pid).ok_or("Tento model zatiaľ nepoznám")?;
    let mut store = load();
    let mem = store.entry(key(c.pid)).or_default();
    if mem.original.is_none() {
        if let Some(r) = read(&c, m)? {
            mem.original = Some(r);
            // záloha musí byť na disku skôr, než niečo prepíšeme
            save(&store)?;
        }
    }
    let mem = store.entry(key(c.pid)).or_default();
    let changes = changes(mem);
    for ch in &changes { write(&c, m, ch)?; }

    let mut now = None;
    if m.readable() {
        for wait in [60, 300] {
            std::thread::sleep(Duration::from_millis(wait));
            now = read(&c, m)?;
            if now.as_ref().is_some_and(|s| changes.iter().all(|ch| s.confirms(ch) != Some(false))) { break; }
        }
    }
    let refused = now.as_ref().is_some_and(|s| changes.iter().any(|ch| s.confirms(ch) == Some(false)));
    if !refused { for ch in &changes { mem.last.apply(ch); } }
    if let Some(r) = &now { mem.last.overlay(r); }
    let v = view(m, now.is_some(), mem);
    save(&store)?;
    if refused { return Err("Headset si zmenu neuložil. Ak beží SteelSeries GG, ukonči ho a skús to znova.".into()); }
    Ok(v)
}

pub fn set(change: Change) -> Result<View, String> { set_all(|_| vec![change]) }

pub fn restore() -> Result<View, String> {
    set_all(|mem| mem.original.as_ref().map(|o| o.changes()).unwrap_or_default())
}
