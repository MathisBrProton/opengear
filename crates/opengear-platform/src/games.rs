//! Games installed on this PC, with the program Windows shows in the foreground while they run.
//!
//! Stores rarely say which executable that is (Steam never does): the install folder is scanned
//! and every program is scored against the name of the game. Read-only, a few seconds at worst:
//! call it from a worker thread.

use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledGame {
    pub name: String,
    pub store: &'static str,
    /// Lower-case file name, as compared with the foreground program (`"cs2.exe"`).
    pub exe: String,
}

/// Directory entries read per game at most: some games ship hundreds of thousands of files.
const SCAN_BUDGET: usize = 20_000;
const SCAN_DEPTH: usize = 6;

/// Programs that ship with games but are never the game.
const NOT_THE_GAME: &[&str] = &[
    "unins",
    "setup",
    "install",
    "crash",
    "report",
    "redist",
    "dxsetup",
    "dotnet",
    "anticheat",
    "battleye",
    "beservice",
    "helper",
    "updat",
    "patch",
    "webview",
    "subprocess",
    "cleanup",
    "touchup",
    "server",
    "ffmpeg",
    "steamcmd",
    "diagnostic",
    "vconsole",
    "python",
    "dxweb",
];
const SKIPPED_DIRS: &[&str] = &[
    "redist",
    "directx",
    "anticheat",
    "battleye",
    "installer",
    "dotnet",
    "crash",
    "sdk",
];

fn normalized(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Initials of a title, numbers kept whole and roman numerals read: "Counter-Strike 2" → "cs2",
/// "Grand Theft Auto V" → "gta5".
fn acronym(name: &str) -> String {
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .enumerate()
        .map(|(i, w)| {
            let roman = match w {
                "II" => "2",
                "III" => "3",
                "IV" => "4",
                "V" => "5",
                "VI" => "6",
                "VII" => "7",
                _ => "",
            };
            if i > 0 && !roman.is_empty() {
                roman.to_string()
            } else if w.chars().all(|c| c.is_ascii_digit()) {
                w.to_string()
            } else {
                w.chars().take(1).flat_map(char::to_lowercase).collect()
            }
        })
        .collect()
}

/// How likely `file` (an `.exe`) is the game itself; `None` when it certainly is not.
fn exe_score(file: &str, game: &str, size: u64, depth: usize, hint: Option<&str>) -> Option<f32> {
    let lower = file.to_lowercase();
    let stem = lower.strip_suffix(".exe")?;
    if NOT_THE_GAME.iter().any(|b| stem.contains(b)) {
        return None;
    }
    let flat = normalized(stem);
    let title = normalized(game);
    let initials = acronym(game);
    let mut score = 0.0;
    // Unreal Engine: the program at the root only starts this one.
    if stem.ends_with("-shipping") {
        score += 100.0;
    }
    if flat == title || initials.len() >= 3 && flat == initials {
        score += 60.0;
    } else if flat.len() >= 4 && title.contains(&flat) || title.len() >= 4 && flat.contains(&title)
    {
        score += 40.0;
    }
    if stem.contains("launcher") {
        score -= 60.0;
    }
    if hint.is_some_and(|h| h.eq_ignore_ascii_case(file)) {
        score += 40.0;
    }
    let mb = (size as f32 / 1_048_576.0).max(0.1);
    score += (mb.log2() * 4.0).clamp(-12.0, 32.0);
    Some(score - depth as f32)
}

/// The program of `dir` that looks most like `game`.
fn main_exe(dir: &Path, game: &str, hint: Option<&str>) -> Option<String> {
    let mut best: Option<(f32, String)> = None;
    let mut budget = SCAN_BUDGET;
    let mut queue = std::collections::VecDeque::from([(dir.to_path_buf(), 0usize)]);
    while let Some((d, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            if budget == 0 {
                return best.map(|b| b.1);
            }
            budget -= 1;
            let name = e.file_name().to_string_lossy().into_owned();
            // `file_type` does not follow links: a junction can never send the scan elsewhere.
            let Ok(kind) = e.file_type() else {
                continue;
            };
            if kind.is_dir() {
                let l = name.to_lowercase();
                if depth < SCAN_DEPTH && !SKIPPED_DIRS.iter().any(|s| l.contains(s)) {
                    queue.push_back((e.path(), depth + 1));
                }
            } else if name.to_lowercase().ends_with(".exe") {
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                if let Some(s) = exe_score(&name, game, size, depth, hint)
                    && best.as_ref().is_none_or(|(b, _)| s > *b)
                {
                    best = Some((s, name.to_lowercase()));
                }
            }
        }
    }
    best.map(|b| b.1)
}

/// Every value of `key` in a Valve KeyValues file (`"key"  "value"` lines).
fn vdf_values(text: &str, key: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let mut parts = l.trim().splitn(5, '"');
            let (_, k, _, v) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
            k.eq_ignore_ascii_case(key).then(|| v.replace("\\\\", "\\"))
        })
        .collect()
}

/// Title and folder of an installed Steam app (`None`: tool, runtime or download in progress).
fn steam_manifest(text: &str) -> Option<(String, String)> {
    let first = |k: &str| vdf_values(text, k).into_iter().next();
    let name = first("name")?;
    const FULLY_INSTALLED: u32 = 4;
    let installed = first("StateFlags")?.parse::<u32>().ok()? & FULLY_INSTALLED != 0;
    let tool = first("appid")? == "228980"
        || name.starts_with("Proton")
        || name.starts_with("Steam Linux Runtime");
    (installed && !tool).then_some((name, first("installdir")?))
}

/// `value` of a `key: "value"` line of a flat YAML file.
fn yaml_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let v = l.trim().strip_prefix(key)?.strip_prefix(':')?.trim();
        Some(v.trim_matches('"').to_string()).filter(|v| !v.is_empty())
    })
}

/// "league_of_legends" → "League of Legends".
fn title_from_id(id: &str) -> String {
    id.split('_')
        .map(|w| match w {
            "of" | "the" | "and" => w.to_string(),
            _ => {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<String>>()
        .join(" ")
}

/// Program names of a `MicrosoftGame.config` (Xbox app).
fn xbox_executable(config: &str) -> Option<String> {
    let tag = config.split("<Executable").skip(1).find_map(|t| {
        let t = t.split('>').next()?;
        t.contains("Name=").then_some(t)
    })?;
    let v = tag.split("Name=\"").nth(1)?.split('"').next()?;
    let file = v.rsplit(['\\', '/']).next()?;
    file.to_lowercase()
        .ends_with(".exe")
        .then(|| file.to_lowercase())
}

fn files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)))
        .collect()
}

fn read_text(p: &Path) -> Option<String> {
    fs::read(p)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// A game found by its store, before its program is looked up.
struct Found {
    name: String,
    store: &'static str,
    dir: PathBuf,
    /// Program announced by the store: a hint, often only a launcher.
    hint: Option<String>,
}

fn steam_games(root: &Path) -> Vec<Found> {
    let mut libraries = vec![root.to_path_buf()];
    if let Some(t) = read_text(&root.join("steamapps").join("libraryfolders.vdf")) {
        libraries.extend(vdf_values(&t, "path").into_iter().map(PathBuf::from));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for lib in libraries {
        let apps = lib.join("steamapps");
        for m in files_with_ext(&apps, "acf") {
            let Some((name, dir)) = read_text(&m).as_deref().and_then(steam_manifest) else {
                continue;
            };
            // The main library is listed twice (root + libraryfolders.vdf).
            if seen.insert(name.clone()) {
                out.push(Found {
                    name,
                    store: "Steam",
                    dir: apps.join("common").join(dir),
                    hint: None,
                });
            }
        }
    }
    out
}

fn epic_games(program_data: &Path) -> Vec<Found> {
    let dir = program_data.join(r"Epic\EpicGamesLauncher\Data\Manifests");
    files_with_ext(&dir, "item")
        .iter()
        .filter_map(|p| {
            let v: serde_json::Value = serde_json::from_str(&read_text(p)?).ok()?;
            let is_game = v["AppCategories"]
                .as_array()
                .is_none_or(|c| c.iter().any(|x| x == "games"));
            let hint = v["LaunchExecutable"]
                .as_str()
                .and_then(|s| s.rsplit(['/', '\\']).next())
                .map(str::to_string);
            is_game.then_some(Found {
                name: v["DisplayName"].as_str()?.to_string(),
                store: "Epic Games",
                dir: PathBuf::from(v["InstallLocation"].as_str()?),
                hint,
            })
        })
        .collect()
}

fn riot_games(program_data: &Path) -> Vec<Found> {
    let root = program_data.join(r"Riot Games\Metadata");
    let mut out = Vec::new();
    for product in fs::read_dir(root).into_iter().flatten().flatten() {
        for f in files_with_ext(&product.path(), "yaml") {
            let id = product.file_name().to_string_lossy().into_owned();
            let id = id.split('.').next().unwrap_or(&id).to_string();
            if id == "riot_client" {
                continue;
            }
            if let Some(dir) =
                read_text(&f).and_then(|t| yaml_value(&t, "product_install_full_path"))
            {
                out.push(Found {
                    name: title_from_id(&id),
                    store: "Riot Games",
                    dir: PathBuf::from(dir),
                    hint: None,
                });
            }
        }
    }
    out
}

fn xbox_games() -> Vec<InstalledGame> {
    let mut out = Vec::new();
    for drive in b'C'..=b'Z' {
        let root = PathBuf::from(format!(r"{}:\XboxGames", drive as char));
        for g in fs::read_dir(root).into_iter().flatten().flatten() {
            let config = g.path().join("Content").join("MicrosoftGame.config");
            if let Some(exe) = read_text(&config).as_deref().and_then(xbox_executable) {
                out.push(InstalledGame {
                    name: g.file_name().to_string_lossy().into_owned(),
                    store: "Xbox",
                    exe,
                });
            }
        }
    }
    out
}

#[cfg(windows)]
mod reg {
    use super::Found;
    use crate::registry::{read_sz, subkeys};
    use std::path::PathBuf;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    pub fn steam_root() -> Option<PathBuf> {
        read_sz(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath")
            .or_else(|| {
                read_sz(
                    HKEY_LOCAL_MACHINE,
                    r"SOFTWARE\WOW6432Node\Valve\Steam",
                    "InstallPath",
                )
            })
            .map(PathBuf::from)
    }

    /// Stores that list their games in the registry.
    pub fn listed_games() -> Vec<Found> {
        let value = |key: &str, name: &str| {
            read_sz(HKEY_LOCAL_MACHINE, key, name).filter(|v| !v.is_empty())
        };
        let mut out = Vec::new();
        const GOG: &str = r"SOFTWARE\WOW6432Node\GOG.com\Games";
        for id in subkeys(HKEY_LOCAL_MACHINE, GOG) {
            let key = format!("{GOG}\\{id}");
            // An add-on depends on its game.
            if value(&key, "dependsOn").is_some() {
                continue;
            }
            if let (Some(name), Some(dir)) = (value(&key, "gameName"), value(&key, "path")) {
                let hint = value(&key, "exeFile")
                    .and_then(|e| e.rsplit(['\\', '/']).next().map(str::to_string));
                out.push(Found {
                    name,
                    store: "GOG",
                    dir: dir.into(),
                    hint,
                });
            }
        }
        const UBISOFT: &str = r"SOFTWARE\WOW6432Node\Ubisoft\Launcher\Installs";
        for id in subkeys(HKEY_LOCAL_MACHINE, UBISOFT) {
            if let Some(dir) = value(&format!("{UBISOFT}\\{id}"), "InstallDir").map(PathBuf::from)
                && let Some(name) = dir.file_name().map(|n| n.to_string_lossy().into_owned())
            {
                out.push(Found {
                    name,
                    store: "Ubisoft",
                    dir,
                    hint: None,
                });
            }
        }
        const EA: &str = r"SOFTWARE\WOW6432Node\EA Games";
        for name in subkeys(HKEY_LOCAL_MACHINE, EA) {
            if let Some(dir) = value(&format!("{EA}\\{name}"), "Install Dir") {
                out.push(Found {
                    name,
                    store: "EA",
                    dir: dir.into(),
                    hint: None,
                });
            }
        }
        const UNINSTALL: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
        for id in subkeys(HKEY_LOCAL_MACHINE, UNINSTALL) {
            let key = format!("{UNINSTALL}\\{id}");
            if value(&key, "Publisher").is_some_and(|p| p.starts_with("Blizzard"))
                && let (Some(name), Some(dir)) =
                    (value(&key, "DisplayName"), value(&key, "InstallLocation"))
                && name != "Battle.net"
            {
                out.push(Found {
                    name,
                    store: "Battle.net",
                    dir: dir.into(),
                    hint: None,
                });
            }
        }
        out
    }
}

#[cfg(not(windows))]
mod reg {
    pub fn steam_root() -> Option<std::path::PathBuf> {
        None
    }
    pub fn listed_games() -> Vec<super::Found> {
        Vec::new()
    }
}

/// Every game whose program was found, sorted by name.
pub fn installed_games() -> Vec<InstalledGame> {
    let mut found = reg::steam_root()
        .map(|r| steam_games(&r))
        .unwrap_or_default();
    if let Some(pd) = std::env::var_os("ProgramData").map(PathBuf::from) {
        found.extend(epic_games(&pd));
        found.extend(riot_games(&pd));
    }
    found.extend(reg::listed_games());

    let mut games: Vec<InstalledGame> = found
        .into_iter()
        .filter_map(|f| {
            let exe = main_exe(&f.dir, &f.name, f.hint.as_deref())?;
            Some(InstalledGame {
                name: f.name.replace(['™', '®'], "").trim().to_string(),
                store: f.store,
                exe,
            })
        })
        .collect();
    games.extend(xbox_games());
    // The same game can be listed by its store and by the registry.
    let mut seen = HashSet::new();
    games.retain(|g| seen.insert((normalized(&g.name), g.exe.clone())));
    games.sort_by_key(|g| g.name.to_lowercase());
    games
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acronyms_read_numbers_and_roman_numerals() {
        assert_eq!(acronym("Counter-Strike 2"), "cs2");
        assert_eq!(acronym("Grand Theft Auto V"), "gta5");
        assert_eq!(acronym("Portal 2"), "p2");
    }

    fn pick(game: &str, files: &[(&str, u64, usize)]) -> String {
        files
            .iter()
            .filter_map(|(f, mb, d)| Some((exe_score(f, game, mb * 1_048_576, *d, None)?, *f)))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| x.1.to_string())
            .unwrap_or_default()
    }

    #[test]
    fn the_game_wins_over_its_launchers_and_tools() {
        assert_eq!(
            pick(
                "Counter-Strike 2",
                &[
                    ("cs2.exe", 3, 3),
                    ("vconsole2.exe", 6, 3),
                    ("csgocfg.exe", 9, 3)
                ]
            ),
            "cs2.exe"
        );
        assert_eq!(
            pick(
                "Grand Theft Auto V",
                &[
                    ("PlayGTAV.exe", 1, 0),
                    ("GTA5.exe", 60, 0),
                    ("GTAVLauncher.exe", 2, 0)
                ]
            ),
            "GTA5.exe"
        );
        assert_eq!(
            pick(
                "Satisfactory",
                &[
                    ("Satisfactory.exe", 1, 0),
                    ("FactoryGame-Win64-Shipping.exe", 90, 3),
                    ("CrashReportClient.exe", 20, 4),
                ]
            ),
            "FactoryGame-Win64-Shipping.exe"
        );
        assert_eq!(
            pick(
                "Hollow Knight",
                &[
                    ("hollow_knight.exe", 1, 0),
                    ("UnityCrashHandler64.exe", 1, 0)
                ]
            ),
            "hollow_knight.exe"
        );
        assert_eq!(pick("X", &[("unins000.exe", 3, 0)]), "");
    }

    #[test]
    fn steam_files_are_parsed() {
        let lib =
            "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\Steam Games\"\n\t}\n}";
        assert_eq!(vdf_values(lib, "path"), [r"D:\Steam Games"]);
        let app = |id: &str, name: &str, flags: &str| {
            format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\t\"installdir\"\t\t\"Dir\"\n}}"
            )
        };
        assert_eq!(
            steam_manifest(&app("730", "Counter-Strike 2", "4")),
            Some(("Counter-Strike 2".into(), "Dir".into()))
        );
        // Still downloading, and the shared redistributables.
        assert_eq!(
            steam_manifest(&app("730", "Counter-Strike 2", "1026")),
            None
        );
        assert_eq!(
            steam_manifest(&app("228980", "Steamworks Common", "4")),
            None
        );
    }

    #[test]
    fn riot_and_xbox_files_are_parsed() {
        let y = "locale_data:\n    default_locale: \"en\"\nproduct_install_full_path: \"C:/Riot Games/VALORANT/live\"\n";
        assert_eq!(
            yaml_value(y, "product_install_full_path").as_deref(),
            Some("C:/Riot Games/VALORANT/live")
        );
        assert_eq!(title_from_id("league_of_legends"), "League of Legends");
        let c = r#"<Game><ExecutableList><Executable Name="bin\Halo.exe" Id="Game"/></ExecutableList></Game>"#;
        assert_eq!(xbox_executable(c).as_deref(), Some("halo.exe"));
        assert_eq!(xbox_executable("<Game/>"), None);
    }

    #[test]
    fn scan_finds_the_program_in_a_real_tree() {
        let dir = std::env::temp_dir().join(format!("opengear-games-{}", std::process::id()));
        let bin = dir.join(r"Game\Binaries\Win64");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(dir.join("_CommonRedist")).unwrap();
        fs::write(dir.join("Game.exe"), [0u8; 64]).unwrap();
        fs::write(bin.join("Game-Win64-Shipping.exe"), [0u8; 4096]).unwrap();
        fs::write(dir.join(r"_CommonRedist\Game.exe"), [0u8; 9000]).unwrap();
        assert_eq!(
            main_exe(&dir, "Game", None).as_deref(),
            Some("game-win64-shipping.exe")
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// Lists the games of the machine running the test: `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads the real stores of this PC"]
    fn list_real_games() {
        let t = std::time::Instant::now();
        for g in installed_games() {
            println!("{:<12} {:<45} {}", g.store, g.name, g.exe);
        }
        println!("{:?}", t.elapsed());
    }
}
