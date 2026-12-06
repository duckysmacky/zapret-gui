//! Building the final winws command line: strategy args + resolved paths + game filter + fakes.

use std::path::Path;

use crate::api::GameFilterMode;
use crate::paths::with_trailing_separator;
use crate::platform::WinwsLaunchSpec;
use crate::upstream::bundle::EngineKind;
use crate::upstream::parser::Strategy;
use crate::upstream::youtube_ws::YoutubeWs;

/// Upstream's "effectively nothing" port.
pub const NO_PORTS: &str = "12";

/// Default Minecraft Java server port, enabled by the Minecraft toggle.
pub const MINECRAFT_PORT: &str = "25565";

/// Upstream's game filter port check: comma-separated `N` / `N-M`, 1..=65535, start ≤ end. Spaces are dropped.
pub fn validate_port_ranges(text: &str) -> Option<String> {
    let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }
    let port = |part: &str| -> Option<u32> {
        if part.is_empty()
            || part.len() > 5
            || part.starts_with('0')
            || !part.chars().all(|ch| ch.is_ascii_digit())
        {
            return None;
        }
        part.parse().ok().filter(|port| (1..=65535).contains(port))
    };
    for item in compact.split(',') {
        let (start, end) = match item.split_once('-') {
            Some((start, end)) => (port(start)?, port(end)?),
            None => {
                let single = port(item)?;
                (single, single)
            }
        };
        if start > end {
            return None;
        }
    }
    Some(compact)
}

/// Like [`validate_port_ranges`], but blank input is valid and means "no ports".
pub fn validate_optional_ports(text: &str) -> Option<String> {
    if text.trim().is_empty() {
        return Some(String::new());
    }
    validate_port_ranges(text)
}

/// (`%GameFilter%`, `%GameFilterTCP%`, `%GameFilterUDP%`) values, as upstream's `load_game_filter` sets them.
pub fn game_filter_ports(
    mode: GameFilterMode,
    tcp_ports: &str,
    udp_ports: &str,
) -> (String, String, String) {
    let (tcp, udp) = (tcp_ports.to_string(), udp_ports.to_string());
    match mode {
        GameFilterMode::Off => (NO_PORTS.into(), NO_PORTS.into(), NO_PORTS.into()),
        GameFilterMode::All => (tcp.clone(), tcp, udp),
        GameFilterMode::Tcp => (tcp.clone(), tcp, NO_PORTS.into()),
        GameFilterMode::Udp => (udp.clone(), NO_PORTS.into(), udp),
    }
}

pub struct LaunchSettings<'a> {
    pub game_filter: GameFilterMode,
    pub game_tcp_ports: &'a str,
    pub game_udp_ports: &'a str,
    /// Chosen fake names (without `.bin`), already checked to exist in the bundle.
    pub fake_discord_udp: Option<&'a str>,
    pub fake_game_udp: Option<&'a str>,
    pub engine: EngineKind,
    /// The bundle's YouTube WS modes (2.x only) and the selected mode name.
    pub youtube_ws: Option<&'a YoutubeWs>,
    pub youtube_ws_mode: &'a str,
    /// Extra ports (Minecraft + custom) handled by an app-generated profile, already validated. Empty = none.
    pub extra_tcp_ports: &'a str,
    pub extra_udp_ports: &'a str,
}

pub struct LaunchDirs<'a> {
    /// Directories with a trailing separator, as upstream's `%BIN%` / `%LISTS%` / `%LUA%` expect.
    pub bin: &'a str,
    pub lists: &'a str,
    pub lua: &'a str,
}

/// Substitutes `%BIN%`, `%LISTS%`, `%LUA%`, the game filter and YouTube WS variables and the active fakes.
pub fn substitute_args(
    args: &[String],
    dirs: &LaunchDirs,
    settings: &LaunchSettings,
) -> Vec<String> {
    let (game_any, game_tcp, game_udp) = game_filter_ports(
        settings.game_filter,
        settings.game_tcp_ports,
        settings.game_udp_ports,
    );
    let ws = settings
        .youtube_ws
        .and_then(|ws| Some((ws, ws.active_mode(settings.youtube_ws_mode)?)));

    let expanded: Vec<String> = args
        .iter()
        .flat_map(|arg| match (arg.as_str(), ws) {
            ("%YoutubeWSOptions%", Some((ws, mode))) => ws.options_args(mode),
            ("%YoutubeWSProfile%", Some((ws, mode))) => ws.profile_args(mode),
            ("%YoutubeWSOptions%" | "%YoutubeWSProfile%", None) => Vec::new(),
            _ => vec![arg.clone()],
        })
        .collect();

    let mut result: Vec<String> = with_extra_ports(expanded, settings)
        .into_iter()
        .map(|mut arg| {
            if settings.engine == EngineKind::Winws {
                if let Some(fake) = settings.fake_discord_udp {
                    arg = arg.replace("%BIN%ACTIVE_DISCORD_UDP.bin", &format!("%BIN%{fake}.bin"));
                }
                if let Some(fake) = settings.fake_game_udp {
                    arg = arg.replace("%BIN%ACTIVE_GAME_UDP.bin", &format!("%BIN%{fake}.bin"));
                }
            }
            arg.replace("%BIN%", dirs.bin)
                .replace("%LISTS%", dirs.lists)
                .replace("%LUA%", dirs.lua)
                .replace("%GameFilterTCP%", &game_tcp)
                .replace("%GameFilterUDP%", &game_udp)
                .replace("%GameFilter%", &game_any)
        })
        .collect();

    if settings.engine == EngineKind::Winws2 {
        let overrides: Vec<String> = [
            ("ACTIVE_DISCORD", settings.fake_discord_udp),
            ("ACTIVE_GAME", settings.fake_game_udp),
        ]
        .into_iter()
        .filter_map(|(blob, fake)| lua_blob_override(blob, &format!("{}{}.bin", dirs.bin, fake?)))
        .collect();
        // After the last `--lua-init`, so they run after upstream's blobs.lua has set the defaults.
        let position = result
            .iter()
            .rposition(|arg| arg.starts_with("--lua-init="))
            .map_or(0, |index| index + 1);
        result.splice(position..position, overrides);
    }
    result
}

/// Joins the Minecraft port (when enabled) and the user's custom TCP ports into one comma-separated list.
pub fn merge_ports(minecraft: bool, custom: &str) -> String {
    let minecraft = minecraft.then_some(MINECRAFT_PORT);
    minecraft
        .into_iter()
        .chain((!custom.is_empty()).then_some(custom))
        .collect::<Vec<_>>()
        .join(",")
}

/// Opens the extra ports in the WinDivert filter and appends a catch-all profile for them (not limited by ipset).
fn with_extra_ports(mut args: Vec<String>, settings: &LaunchSettings) -> Vec<String> {
    let winws2 = settings.engine == EngineKind::Winws2;
    let (wf_tcp, wf_udp) = if winws2 {
        ("--wf-tcp-out", "--wf-udp-out")
    } else {
        ("--wf-tcp", "--wf-udp")
    };

    let mut profiles = Vec::new();
    for (ports, wf_flag, udp) in [
        (settings.extra_tcp_ports, wf_tcp, false),
        (settings.extra_udp_ports, wf_udp, true),
    ] {
        if ports.is_empty() {
            continue;
        }
        add_wf_ports(&mut args, wf_flag, ports);
        profiles.push(extra_profile(winws2, udp, ports));
    }

    for profile in profiles {
        if args.last().is_some_and(|last| last != "--new") {
            args.push("--new".into());
        }
        args.extend(profile);
    }
    args
}

/// Appends `ports` to the strategy's `<flag>=...` value, or adds the flag if the strategy has none.
fn add_wf_ports(args: &mut Vec<String>, flag: &str, ports: &str) {
    let prefix = format!("{flag}=");
    match args.iter_mut().find(|arg| arg.starts_with(&prefix)) {
        Some(arg) => {
            arg.push(',');
            arg.push_str(ports);
        }
        None => args.insert(0, format!("{prefix}{ports}")),
    }
}

/// Profile args (still with `%BIN%` / `%LISTS%`) for the extra ports. Modeled on upstream's own game filter profiles.
fn extra_profile(winws2: bool, udp: bool, ports: &str) -> Vec<String> {
    let proto = if udp { "udp" } else { "tcp" };
    let mut profile: Vec<String> = Vec::new();
    if winws2 {
        profile.push(format!("--name=Extra {}", proto.to_uppercase()));
    }
    profile.push(format!("--filter-{proto}={ports}"));
    profile.extend(
        ["ipset-exclude", "ipset-exclude-user"]
            .map(|list| format!("--ipset-exclude=%LISTS%{list}.txt")),
    );

    let rest: &[&str] = match (winws2, udp) {
        (false, false) => &[
            "--dpi-desync=multisplit",
            "--dpi-desync-any-protocol=1",
            "--dpi-desync-cutoff=n5",
            "--dpi-desync-split-seqovl=582",
            "--dpi-desync-split-pos=1",
            "--dpi-desync-split-seqovl-pattern=%BIN%tls_clienthello_4pda_to.bin",
        ],
        (false, true) => &[
            "--dpi-desync=fake",
            "--dpi-desync-repeats=12",
            "--dpi-desync-any-protocol=1",
            "--dpi-desync-fake-unknown-udp=%BIN%ACTIVE_GAME_UDP.bin",
            "--dpi-desync-cutoff=n3",
        ],
        (true, false) => &[
            "--out-range=-n4",
            "--payload=tls_client_hello",
            "--lua-desync=fake:blob=stun2:tcp_ts=-600000:repeats=6",
            "--lua-desync=fake:blob=tls_google2:tcp_ts=-600000:repeats=6",
            "--lua-desync=fakedsplit:tcp_ts=-600000:repeats=6",
            "--payload=http_req",
            "--lua-desync=fake:blob=tls_sferum:tcp_ts=-600000:repeats=6",
            "--lua-desync=fakedsplit:tcp_ts=-600000:repeats=6",
            "--payload=unknown",
            "--lua-desync=fake:blob=stun2:tcp_ts=-600000:repeats=6:payload=all",
            "--lua-desync=fake:blob=tls_google2:tcp_ts=-600000:repeats=6:payload=all",
            "--lua-desync=fakedsplit:tcp_ts=-600000:repeats=6:payload=all",
        ],
        (true, true) => &[
            "--out-range=-n3",
            "--payload=all",
            "--lua-desync=fake:blob=ACTIVE_GAME:repeats=12:payload=all",
        ],
    };
    profile.extend(rest.iter().map(|arg| arg.to_string()));
    profile
}

/// Inline Lua that replaces a zapret2 blob with a file's contents. `--blob` can't do it: it runs before `--lua-init`.
fn lua_blob_override(blob: &str, path: &str) -> Option<String> {
    if path.contains("]==]") {
        tracing::warn!("fake path not usable in Lua: {path}");
        return None;
    }
    Some(format!(
        "--lua-init={blob}=(function() local f=assert(io.open([==[{path}]==],\"rb\")) \
         local d=f:read(\"*a\") f:close() return d end)()"
    ))
}

pub fn launch_spec(
    strategy: &Strategy,
    bundle_dir: &Path,
    runtime_lists_dir: &Path,
    settings: &LaunchSettings,
) -> WinwsLaunchSpec {
    let bin_dir = bundle_dir.join("bin");
    let dirs = LaunchDirs {
        bin: &with_trailing_separator(&bin_dir),
        lists: &with_trailing_separator(runtime_lists_dir),
        lua: &with_trailing_separator(&bundle_dir.join("lua")),
    };
    WinwsLaunchSpec {
        executable: bin_dir.join(settings.engine.exe_name()),
        args: substitute_args(&strategy.args, &dirs, settings),
        working_dir: bin_dir,
        strategy_name: strategy.name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_validation() {
        assert_eq!(
            validate_port_ranges("1024-65535").as_deref(),
            Some("1024-65535")
        );
        assert_eq!(
            validate_port_ranges(" 1024-1934, 1936-65535 ").as_deref(),
            Some("1024-1934,1936-65535")
        );
        for bad in ["", "0", "65536", "10-5", "a", "1--2", "1,", "01", "1-2-3"] {
            assert_eq!(validate_port_ranges(bad), None, "{bad}");
        }
    }

    #[test]
    fn optional_ports() {
        assert_eq!(validate_optional_ports("  ").as_deref(), Some(""));
        assert_eq!(validate_optional_ports("1, 2").as_deref(), Some("1,2"));
        assert_eq!(validate_optional_ports("x"), None);
    }

    #[test]
    fn game_filter_modes() {
        let ports = |mode| game_filter_ports(mode, "1000-2000", "3000-4000");
        assert_eq!(
            ports(GameFilterMode::Off),
            ("12".into(), "12".into(), "12".into())
        );
        assert_eq!(
            ports(GameFilterMode::All),
            ("1000-2000".into(), "1000-2000".into(), "3000-4000".into())
        );
        assert_eq!(
            ports(GameFilterMode::Tcp),
            ("1000-2000".into(), "1000-2000".into(), "12".into())
        );
        assert_eq!(
            ports(GameFilterMode::Udp),
            ("3000-4000".into(), "12".into(), "3000-4000".into())
        );
    }

    const DIRS: LaunchDirs = LaunchDirs {
        bin: "C:\\b\\bin\\",
        lists: "C:\\r\\lists\\",
        lua: "C:\\b\\lua\\",
    };

    #[test]
    fn zapret2_ws_splice_and_fakes() {
        let ws = YoutubeWs {
            modes: vec![crate::upstream::youtube_ws::WsMode {
                name: "ws".into(),
                actions: vec!["--act".into()],
                extra: vec!["--extra".into()],
            }],
            options: vec!["--lua-init=@%LUA%ws.lua".into()],
            profile: vec![
                "--name=WS".into(),
                "%YoutubeWSActions%".into(),
                "--new".into(),
            ],
        };
        let args: Vec<String> = [
            "--wf-tcp-out=443",
            "%YoutubeWSOptions%",
            "--lua-init=@%LUA%blobs.lua",
            "%YoutubeWSProfile%",
            "--lua-desync=fake:blob=ACTIVE_DISCORD",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let mut settings = LaunchSettings {
            game_filter: GameFilterMode::Off,
            game_tcp_ports: "1024-65535",
            game_udp_ports: "1024-65535",
            fake_discord_udp: Some("stun"),
            fake_game_udp: None,
            engine: EngineKind::Winws2,
            youtube_ws: Some(&ws),
            youtube_ws_mode: "ws",
            extra_tcp_ports: "",
            extra_udp_ports: "",
        };
        let result = substitute_args(&args, &DIRS, &settings);
        assert_eq!(
            result[..4],
            [
                "--wf-tcp-out=443",
                "--lua-init=@C:\\b\\lua\\ws.lua",
                "--extra",
                "--lua-init=@C:\\b\\lua\\blobs.lua",
            ]
        );
        assert!(result[4].starts_with("--lua-init=ACTIVE_DISCORD="));
        assert!(result[4].contains("[==[C:\\b\\bin\\stun.bin]==]"));
        assert_eq!(
            result[5..],
            [
                "--name=WS",
                "--act",
                "--new",
                "--lua-desync=fake:blob=ACTIVE_DISCORD"
            ]
        );

        settings.youtube_ws_mode = "disabled";
        settings.fake_discord_udp = None;
        assert_eq!(
            substitute_args(&args, &DIRS, &settings),
            vec![
                "--wf-tcp-out=443",
                "--lua-init=@C:\\b\\lua\\blobs.lua",
                "--lua-desync=fake:blob=ACTIVE_DISCORD"
            ]
        );
    }

    #[test]
    fn substitution() {
        let args: Vec<String> = [
            "--wf-tcp=80,443,%GameFilterTCP%",
            "--wf-udp=443,%GameFilterUDP%",
            "--old=%GameFilter%",
            "--hostlist=%LISTS%list-general.txt",
            "--fake=%BIN%ACTIVE_DISCORD_UDP.bin",
            "--game-fake=%BIN%ACTIVE_GAME_UDP.bin",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let settings = LaunchSettings {
            game_filter: GameFilterMode::Tcp,
            game_tcp_ports: "1024-65535",
            game_udp_ports: "1024-65535",
            fake_discord_udp: Some("stun"),
            fake_game_udp: None,
            engine: EngineKind::Winws,
            youtube_ws: None,
            youtube_ws_mode: "",
            extra_tcp_ports: "",
            extra_udp_ports: "",
        };
        let result = substitute_args(&args, &DIRS, &settings);
        assert_eq!(
            result,
            vec![
                "--wf-tcp=80,443,1024-65535",
                "--wf-udp=443,12",
                "--old=1024-65535",
                "--hostlist=C:\\r\\lists\\list-general.txt",
                "--fake=C:\\b\\bin\\stun.bin",
                "--game-fake=C:\\b\\bin\\ACTIVE_GAME_UDP.bin",
            ]
        );
    }
    #[test]
    fn merging_extra_ports() {
        assert_eq!(merge_ports(false, ""), "");
        assert_eq!(merge_ports(true, ""), "25565");
        assert_eq!(merge_ports(false, "27015-27030"), "27015-27030");
        assert_eq!(merge_ports(true, "27015"), "25565,27015");
    }

    fn extra_settings(
        engine: EngineKind,
        tcp: &'static str,
        udp: &'static str,
    ) -> LaunchSettings<'static> {
        LaunchSettings {
            game_filter: GameFilterMode::Off,
            game_tcp_ports: "1024-65535",
            game_udp_ports: "1024-65535",
            fake_discord_udp: None,
            fake_game_udp: None,
            engine,
            youtube_ws: None,
            youtube_ws_mode: "",
            extra_tcp_ports: tcp,
            extra_udp_ports: udp,
        }
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn extra_ports_winws() {
        let args = strings(&[
            "--wf-tcp=80,443",
            "--wf-udp=443",
            "--filter-tcp=443",
            "--hostlist=x",
        ]);
        let result = substitute_args(
            &args,
            &DIRS,
            &extra_settings(EngineKind::Winws, "25565", "19132"),
        );
        assert_eq!(result[..2], ["--wf-tcp=80,443,25565", "--wf-udp=443,19132"]);
        assert_eq!(result[4], "--new");
        assert_eq!(result[5], "--filter-tcp=25565");
        assert!(result.contains(&"--ipset-exclude=C:\\r\\lists\\ipset-exclude.txt".to_string()));
        assert!(
            result.contains(
                &"--dpi-desync-split-seqovl-pattern=C:\\b\\bin\\tls_clienthello_4pda_to.bin"
                    .to_string()
            )
        );
        assert_eq!(result.iter().filter(|arg| *arg == "--new").count(), 2);
        assert!(result.contains(&"--filter-udp=19132".to_string()));
        assert!(result.iter().all(|arg| !arg.contains('%')));
    }

    #[test]
    fn extra_ports_winws2_without_double_new() {
        let args = strings(&["--wf-tcp-out=443", "--filter-tcp=443", "--new"]);
        let result = substitute_args(
            &args,
            &DIRS,
            &extra_settings(EngineKind::Winws2, "25565", ""),
        );
        assert_eq!(result[0], "--wf-tcp-out=443,25565");
        assert_eq!(result[3], "--name=Extra TCP");
        assert_eq!(result.iter().filter(|arg| *arg == "--new").count(), 1);
        assert!(result.iter().any(|arg| arg.starts_with("--lua-desync=")));
    }

    #[test]
    fn extra_ports_add_missing_wf_flag_and_noop_when_empty() {
        let args = strings(&["--filter-tcp=443"]);
        let result = substitute_args(
            &args,
            &DIRS,
            &extra_settings(EngineKind::Winws, "25565", ""),
        );
        assert_eq!(result[0], "--wf-tcp=25565");

        let result = substitute_args(&args, &DIRS, &extra_settings(EngineKind::Winws, "", ""));
        assert_eq!(result, args);
    }
}
