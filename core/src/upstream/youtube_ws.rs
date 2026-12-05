//! Upstream 2.x "YouTube WS" modes, read from `service.bat` as text (D1).

use serde::{Deserialize, Serialize};

use super::parser::tokenize;

pub const DISABLED: &str = "disabled";
pub const DEFAULT_MODE: &str = "ws-disorder";

const ACTIONS_PLACEHOLDER: &str = "%YoutubeWSActions%";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsMode {
    pub name: String,
    /// ClientHello actions spliced into the profile.
    pub actions: Vec<String>,
    /// Optional global arguments appended to the options.
    pub extra: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct YoutubeWs {
    pub modes: Vec<WsMode>,
    /// Global arguments (`%YoutubeWSOptions%`), Lua paths as `%LUA%...`.
    pub options: Vec<String>,
    /// The googlevideo profile (`%YoutubeWSProfile%`) with the actions placeholder still in place.
    pub profile: Vec<String>,
}

impl YoutubeWs {
    pub fn mode_names(&self) -> Vec<String> {
        self.modes.iter().map(|mode| mode.name.clone()).collect()
    }

    /// The active mode, or `None` when disabled. Unknown names fall back to disabled, like upstream.
    pub fn active_mode(&self, name: &str) -> Option<&WsMode> {
        (name != DISABLED)
            .then(|| self.modes.iter().find(|mode| mode.name == name))
            .flatten()
    }

    pub fn options_args(&self, mode: &WsMode) -> Vec<String> {
        self.options.iter().chain(&mode.extra).cloned().collect()
    }

    pub fn profile_args(&self, mode: &WsMode) -> Vec<String> {
        self.profile
            .iter()
            .flat_map(|arg| {
                if arg == ACTIONS_PLACEHOLDER {
                    mode.actions.clone()
                } else {
                    vec![arg.clone()]
                }
            })
            .collect()
    }
}

/// `None` if the file has no WS modes or uses anything not understood (never guess).
pub fn parse_youtube_ws(service_bat: &str) -> Option<YoutubeWs> {
    let mut modes = Vec::new();
    let mut options = None;
    let mut profile = None;

    for line in service_bat.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("call :youtube_ws_mode ") {
            let parts = tokenize(rest).ok()?;
            let (name, rest) = parts.split_first()?;
            let tokens = |index: usize| -> Option<Vec<String>> {
                rest.get(index)
                    .map_or(Ok(Vec::new()), |text| tokenize(text))
                    .ok()
            };
            modes.push(WsMode {
                name: name.clone(),
                actions: tokens(0)?,
                extra: tokens(1)?,
            });
        } else if let Some(value) = set_value(line, "YoutubeWSOptions") {
            options = Some(value);
        } else if let Some(value) = set_value(line, "YoutubeWSProfile") {
            profile = Some(value);
        }
    }

    let options: Vec<String> = tokenize(&options?)
        .ok()?
        .into_iter()
        .map(|arg| arg.replace(r"..\lua\", "%LUA%"))
        .collect();
    let profile = tokenize(&profile?).ok()?;

    let only_known = |args: &[String], allowed: &[&str]| {
        args.iter().all(|arg| {
            let mut rest = arg.as_str();
            while let Some(start) = rest.find('%') {
                let after = &rest[start + 1..];
                let Some(end) = after.find('%') else {
                    return false;
                };
                if !allowed.contains(&&after[..end]) {
                    return false;
                }
                rest = &after[end + 1..];
            }
            true
        })
    };
    let modes_ok = modes
        .iter()
        .all(|mode| only_known(&mode.actions, &[]) && only_known(&mode.extra, &[]));
    let usable = modes.iter().any(|mode| mode.name != DISABLED)
        && modes_ok
        && only_known(&options, &["LUA"])
        && only_known(&profile, &["YoutubeWSActions"])
        && profile.iter().any(|arg| arg == ACTIONS_PLACEHOLDER);

    usable.then_some(YoutubeWs {
        modes,
        options,
        profile,
    })
}

/// The non-empty value of a top-level `set "NAME=value"` line.
fn set_value(line: &str, name: &str) -> Option<String> {
    let value = line
        .strip_prefix("set \"")?
        .strip_prefix(name)?
        .strip_prefix('=')?
        .strip_suffix('"')?;
    (!value.is_empty()).then(|| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upstream() -> YoutubeWs {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/2.0.0/service.bat"
        );
        parse_youtube_ws(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn upstream_2_0_0_modes() {
        let ws = upstream();
        assert_eq!(
            ws.mode_names(),
            vec!["disabled", "ws-fake", "ws-disorder", "ws-disorder2"]
        );
        assert_eq!(
            ws.options,
            vec![
                "--wf-tcp-empty=1",
                "--ipcache-hostname=1",
                "--lua-init=@%LUA%wssize-compensate.lua",
                "--lua-init=@%LUA%wssize-retry.lua"
            ]
        );

        let fake = ws.active_mode("ws-fake").unwrap();
        assert_eq!(fake.extra, vec!["--blob=gz:0x00000000"]);
        assert_eq!(
            ws.options_args(fake).last().unwrap(),
            "--blob=gz:0x00000000"
        );

        let disorder = ws.active_mode(DEFAULT_MODE).unwrap();
        let profile = ws.profile_args(disorder);
        assert_eq!(profile.first().unwrap(), "--name=GooglevideoWS");
        assert_eq!(profile.last().unwrap(), "--new");
        assert!(
            profile.contains(&"--lua-desync=multidisorder:pos=1,midsld-1:ip_id=zero".to_string())
        );
        assert!(!profile.iter().any(|arg| arg.contains('%')));

        assert_eq!(ws.active_mode(DISABLED), None);
        assert_eq!(ws.active_mode("unknown"), None);
    }

    #[test]
    fn unknown_variables_disable_ws() {
        let text = "call :youtube_ws_mode disabled\r\ncall :youtube_ws_mode ws \"--a=%X%\"\r\n\
                    set \"YoutubeWSOptions=--b\"\r\nset \"YoutubeWSProfile=--c %YoutubeWSActions% --new\"\r\n";
        assert_eq!(parse_youtube_ws(text), None);
        assert!(parse_youtube_ws(&text.replace("%X%", "1")).is_some());
        assert_eq!(parse_youtube_ws("echo nothing"), None);
    }
}
