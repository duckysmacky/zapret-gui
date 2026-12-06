//! Parser snapshots over strategy files from several upstream releases (UPSTREAM.md: mandatory).

use std::path::Path;

use zapret_core::GameFilterMode;
use zapret_core::runner::{LaunchDirs, LaunchSettings, substitute_args};
use zapret_core::upstream::bundle::{EngineKind, strategy_files};
use zapret_core::upstream::parser::parse_strategy;
use zapret_core::upstream::youtube_ws::{DEFAULT_MODE, DISABLED, parse_youtube_ws};

#[test]
fn upstream_strategies() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for version in ["1.9.9b", "1.10.0", "1.10.4", "2.0.0"] {
        let dir = fixtures.join(version);
        let engine = if version.starts_with('2') {
            EngineKind::Winws2
        } else {
            EngineKind::Winws
        };
        let youtube_ws = std::fs::read_to_string(dir.join("service.bat"))
            .ok()
            .and_then(|text| parse_youtube_ws(&text));
        assert_eq!(
            youtube_ws.is_some(),
            engine == EngineKind::Winws2,
            "{version}"
        );
        let files = strategy_files(&dir);
        assert_eq!(files.len(), 4, "{version}");
        for (name, path) in files {
            let text = String::from_utf8(std::fs::read(&path).unwrap()).unwrap();
            let strategy = parse_strategy(&name, &text);
            assert_eq!(strategy.parse_error, None, "{version}/{name}");
            let dirs = LaunchDirs {
                bin: r"C:\B\bin\",
                lists: r"C:\R\lists\",
                lua: r"C:\B\lua\",
            };
            for mode in [DEFAULT_MODE, DISABLED] {
                let settings = LaunchSettings {
                    game_filter: GameFilterMode::All,
                    game_tcp_ports: "1024-65535",
                    game_udp_ports: "1024-65535",
                    fake_discord_udp: Some("stun"),
                    fake_game_udp: None,
                    engine,
                    youtube_ws: youtube_ws.as_ref(),
                    youtube_ws_mode: mode,
                    extra_tcp_ports: "25565",
                    extra_udp_ports: "19132",
                };
                let args = substitute_args(&strategy.args, &dirs, &settings);
                assert!(
                    args.iter().all(|arg| !arg.contains('%')),
                    "{version}/{name}: unresolved variable"
                );
            }
            insta::assert_debug_snapshot!(format!("{version}__{name}"), strategy.args);
        }
    }
}
