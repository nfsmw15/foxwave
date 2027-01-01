//! Status from games: notices a running Steam game or a program the user
//! picked and shows a text for it instead of the own status.
//!
//! Everything is looked up on this computer, without internet and without a
//! list of games. Servers only ever get the finished text.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use foxwave_client_core::protocol::MAX_STATUS_LEN;
use serde::Serialize;
use tauri::State;

use crate::settings::{Activity, GAME_PLACEHOLDER};
use crate::App;

const INTERVAL: Duration = Duration::from_secs(5);

/// A running program of this user.
#[derive(Clone, Debug, Default)]
struct Process {
    /// What it's called; the first one is the best for showing.
    names: Vec<String>,
    /// Steam game it was started for (Linux).
    steam_app: Option<u32>,
}

/// "C:\Games\Foo.exe", "/usr/bin/foo" → "Foo", "foo"
fn program_name(path: &str) -> &str {
    let name = path.trim().rsplit(['/', '\\']).next().unwrap_or_default();
    match name.len().checked_sub(4).and_then(|at| name.split_at_checked(at)) {
        Some((stem, ext)) if ext.eq_ignore_ascii_case(".exe") => stem,
        _ => name,
    }
}

/// Value of a key in Valve's text format (`"key"  "value"` on one line).
fn vdf_values<'a>(text: &'a str, key: &'a str) -> impl Iterator<Item = String> + 'a {
    text.lines().filter_map(move |line| {
        let rest = line.trim().strip_prefix('"')?;
        let (found, rest) = rest.split_once('"')?;
        if !found.eq_ignore_ascii_case(key) {
            return None;
        }
        let mut value = String::new();
        let mut chars = rest.trim_start().strip_prefix('"')?.chars();
        loop {
            match chars.next()? {
                '"' => return Some(value),
                '\\' => value.push(chars.next()?),
                c => value.push(c),
            }
        }
    })
}

/// Name of an installed Steam game, from the library it is installed in.
fn steam_game_name(roots: &[PathBuf], app: u32) -> Option<String> {
    let manifest = |library: &Path| {
        let text = std::fs::read_to_string(library.join(format!("steamapps/appmanifest_{app}.acf"))).ok()?;
        let name = vdf_values(&text, "name").next()?;
        Some(name.trim().to_string()).filter(|n| !n.is_empty())
    };
    roots.iter().find_map(|root| {
        manifest(root).or_else(|| {
            let folders = std::fs::read_to_string(root.join("steamapps/libraryfolders.vdf")).ok()?;
            let found = vdf_values(&folders, "path").find_map(|path| manifest(Path::new(&path)));
            found
        })
    })
}

/// The status to show: programs the user picked come first, in their order.
fn status_text(activity: &Activity, processes: &[Process], game: Option<&str>) -> Option<String> {
    let fill = |name: &str| activity.template.replace(GAME_PLACEHOLDER, name);
    let program = activity.programs.iter().find_map(|p| {
        let wanted = program_name(&p.program);
        let runs = !wanted.is_empty()
            && processes.iter().flat_map(|p| &p.names).any(|n| n.to_lowercase() == wanted.to_lowercase());
        runs.then(|| match p.text.trim() {
            "" => fill(wanted),
            name if p.game => fill(name),
            text => text.to_string(),
        })
    });
    let text = program.or_else(|| {
        let game = game?;
        let hidden = activity.hidden.iter().any(|h| h.trim().to_lowercase() == game.to_lowercase());
        (!hidden).then(|| fill(game))
    })?;
    let text: String = text.trim().chars().take(MAX_STATUS_LEN).collect();
    Some(text).filter(|t| !t.is_empty())
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    /// Steam starts games as "reaper SteamLaunch AppId=440 -- …".
    fn launched_app(args: &[&str]) -> Option<u32> {
        let at = args.iter().position(|a| *a == "SteamLaunch")?;
        args[at + 1..].iter().find_map(|a| a.strip_prefix("AppId=")?.parse().ok())
    }

    pub fn processes() -> Vec<Process> {
        let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
            return Vec::new();
        };
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
            .filter(|e| e.metadata().is_ok_and(|m| m.uid() == me))
            .filter_map(|e| {
                let dir = e.path();
                let cmdline = std::fs::read(dir.join("cmdline")).ok()?;
                let cmdline = String::from_utf8_lossy(&cmdline);
                let args: Vec<&str> = cmdline.split('\0').collect();
                let exe = std::fs::read_link(dir.join("exe")).unwrap_or_default();
                let exe = exe.to_string_lossy();
                let comm = std::fs::read_to_string(dir.join("comm")).unwrap_or_default();
                let started = args.first().copied().unwrap_or_default();
                let mut names = vec![exe.trim_end_matches(" (deleted)"), started, &comm];
                if started.contains('\\') {
                    // Windows program: `exe` is only Wine itself.
                    names.swap(0, 1);
                }
                let mut names: Vec<String> = names.into_iter().map(|n| program_name(n).to_string()).collect();
                names.retain(|n| !n.is_empty());
                Some(Process { names, steam_app: launched_app(&args) })
            })
            .collect()
    }

    pub fn steam_game(processes: &[Process]) -> Option<String> {
        let home = dirs::home_dir()?;
        let roots = [
            ".local/share/Steam",
            ".steam/steam",
            ".steam/root",
            ".steam/debian-installation",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam",
            "snap/steam/common/.local/share/Steam",
        ]
        .map(|dir| home.join(dir));
        processes.iter().filter_map(|p| p.steam_app).find_map(|app| steam_game_name(&roots, app))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn finds_the_app_steam_launched() {
            let args = ["/home/a/.local/share/Steam/ubuntu12_32/reaper", "SteamLaunch", "AppId=440", "--", "hl2.sh"];
            assert_eq!(launched_app(&args), Some(440));
            assert_eq!(launched_app(&["bash", "AppId=440"]), None);
            assert_eq!(launched_app(&["reaper", "SteamLaunch"]), None);
        }

        #[test]
        fn sees_running_processes() {
            let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
            // The child may not have become "sleep" yet.
            let found = (0..50).any(|_| {
                std::thread::sleep(Duration::from_millis(20));
                processes().iter().any(|p| p.names.iter().any(|n| n == "sleep"))
            });
            child.kill().unwrap();
            child.wait().unwrap();
            assert!(found);
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;

    fn session(pid: u32) -> Option<u32> {
        let mut session = 0;
        // SAFETY: plain call with a valid pointer to a local.
        (unsafe { ProcessIdToSessionId(pid, &mut session) } != 0).then_some(session)
    }

    pub fn processes() -> Vec<Process> {
        let mine = session(std::process::id());
        let mut found = Vec::new();
        // SAFETY: the snapshot handle is checked and closed, and the entry
        // is a local with its size set as the API requires.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return found;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry);
            while more != 0 {
                // Leave out services and other people's programs.
                let other = session(entry.th32ProcessID).is_some_and(|s| Some(s) != mine);
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if !other && !name.is_empty() {
                    found.push(Process { names: vec![program_name(&name).to_string()], steam_app: None });
                }
                more = Process32NextW(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
        }
        found
    }

    pub fn steam_game(processes: &[Process]) -> Option<String> {
        // The registry keeps the last game if Steam crashed.
        if !processes.iter().flat_map(|p| &p.names).any(|n| n.eq_ignore_ascii_case("steam")) {
            return None;
        }
        let steam = windows_registry::CURRENT_USER.open("Software\\Valve\\Steam").ok()?;
        let app = steam.get_u32("RunningAppID").ok().filter(|&app| app != 0)?;
        steam_game_name(&[PathBuf::from(steam.get_string("SteamPath").ok()?)], app)
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod system {
    use super::*;

    pub fn processes() -> Vec<Process> {
        Vec::new()
    }

    pub fn steam_game(_: &[Process]) -> Option<String> {
        None
    }
}

/// Keeps the status up to date while the user wants this.
#[cfg(desktop)]
pub async fn run(app: Arc<App>) {
    let mut last = None;
    // Right away after changed settings; otherwise a program has to be there
    // (or gone) twice in a row, so short-lived ones don't flicker.
    let mut at_once = true;
    loop {
        let activity = app.settings.lock().unwrap().activity.clone();
        if !activity.enabled {
            app.set_activity(None);
            last = None;
            app.activity_changed.notified().await;
            at_once = true;
            continue;
        }
        let used = activity.clone();
        let text = tauri::async_runtime::spawn_blocking(move || {
            let processes = system::processes();
            status_text(&used, &processes, system::steam_game(&processes).as_deref())
        })
        .await
        .unwrap_or_default();
        // Switched off or changed while looking: start over.
        if app.settings.lock().unwrap().activity != activity {
            at_once = true;
            continue;
        }
        if at_once || text == last {
            app.set_activity(text.clone());
        }
        last = text;
        at_once = tokio::select! {
            _ = tokio::time::sleep(INTERVAL) => false,
            _ = app.activity_changed.notified() => true,
        };
    }
}

#[derive(Serialize)]
pub struct Running {
    /// Steam game running right now.
    game: Option<String>,
    programs: Vec<String>,
}

/// What runs right now, for picking a program in the settings.
#[tauri::command]
pub async fn running_programs(_app: State<'_, Arc<App>>) -> Result<Running, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let processes = system::processes();
        let game = system::steam_game(&processes);
        let mut programs: Vec<String> = processes.into_iter().filter_map(|p| p.names.into_iter().next()).collect();
        programs.sort_by_key(|n| n.to_lowercase());
        programs.dedup_by_key(|n| n.to_lowercase());
        Running { game, programs }
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ActivityProgram;

    fn running(names: &[&str]) -> Vec<Process> {
        names.iter().map(|n| Process { names: vec![n.to_string()], steam_app: None }).collect()
    }

    #[test]
    fn program_names_without_folder_and_exe() {
        assert_eq!(program_name("C:\\Spiele\\Foo Bar.EXE"), "Foo Bar");
        assert_eq!(program_name("/usr/bin/obs"), "obs");
        assert_eq!(program_name("obs\n"), "obs");
        assert_eq!(program_name("größe"), "größe");
        assert_eq!(program_name(""), "");
    }

    #[test]
    fn game_names_from_steam_libraries() {
        let dir = std::env::temp_dir().join(format!("foxwave-steam-{}", std::process::id()));
        let (root, other) = (dir.join("Steam"), dir.join("Zweite \"Platte\""));
        std::fs::create_dir_all(root.join("steamapps")).unwrap();
        std::fs::create_dir_all(other.join("steamapps")).unwrap();
        let escaped = other.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
        std::fs::write(
            root.join("steamapps/libraryfolders.vdf"),
            format!("\"libraryfolders\"\n{{\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{escaped}\"\n\t}}\n}}\n"),
        )
        .unwrap();
        let acf = |name: &str| format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"1\"\n\t\"name\"\t\t\"{name}\"\n}}\n");
        std::fs::write(root.join("steamapps/appmanifest_440.acf"), acf("Team Fortress 2")).unwrap();
        std::fs::write(other.join("steamapps/appmanifest_7.acf"), acf("Das \\\"Spiel\\\"")).unwrap();
        let roots = [dir.join("gibt es nicht"), root];
        let names = [440, 7, 8].map(|app| steam_game_name(&roots, app));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(names[0].as_deref(), Some("Team Fortress 2"));
        assert_eq!(names[1].as_deref(), Some("Das \"Spiel\""));
        assert_eq!(names[2], None);
    }

    #[test]
    fn own_programs_before_games_and_hidden_games() {
        let mut a = Activity {
            programs: vec![
                ActivityProgram { program: "obs64.exe".into(), text: "Streamt gerade".into(), game: false },
                ActivityProgram { program: "Minecraft".into(), text: String::new(), game: true },
                ActivityProgram { program: "WizardGraphicalClient.exe".into(), text: "Wizard101".into(), game: true },
                ActivityProgram::default(),
            ],
            hidden: vec!["peinlich ".into()],
            ..Default::default()
        };
        assert_eq!(status_text(&a, &running(&["bash"]), None), None);
        assert_eq!(status_text(&a, &running(&["bash"]), Some("Portal")).as_deref(), Some("Spielt Portal"));
        assert_eq!(status_text(&a, &running(&["OBS64"]), Some("Portal")).as_deref(), Some("Streamt gerade"));
        assert_eq!(status_text(&a, &running(&["minecraft"]), None).as_deref(), Some("Spielt Minecraft"));
        assert_eq!(status_text(&a, &running(&["WizardGraphicalClient"]), None).as_deref(), Some("Spielt Wizard101"));
        assert_eq!(status_text(&a, &[], Some("Peinlich")), None);
        a.template = "  ".into();
        assert_eq!(status_text(&a, &[], Some("Portal")), None);
        a.template = "{spiel}".into();
        assert_eq!(status_text(&a, &[], Some(&"ä".repeat(200))).unwrap().chars().count(), MAX_STATUS_LEN);
    }
}
