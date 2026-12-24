use super::{
    saved_proxy_port, words, AppRuntime, Field, Kind, Lang, NetworkSettingGroup, Platform, Row,
    Stamp,
};

#[derive(Clone, Copy)]
enum CommandShell {
    Unix,
    Cmd,
    PowerShell,
}

const SHELLS: [CommandShell; 3] = [
    CommandShell::Unix,
    CommandShell::Cmd,
    CommandShell::PowerShell,
];

impl CommandShell {
    fn title(self) -> &'static str {
        match self {
            Self::Unix => "macOS / Linux (Bash · Zsh)",
            Self::Cmd => "Windows (CMD)",
            Self::PowerShell => "Windows (PowerShell)",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Unix => "unix",
            Self::Cmd => "cmd",
            Self::PowerShell => "powershell",
        }
    }

    fn matches(self, platform: Platform) -> bool {
        match platform {
            Platform::Win => !matches!(self, Self::Unix),
            Platform::Mac | Platform::Linux => matches!(self, Self::Unix),
            _ => true,
        }
    }

    fn commands(self, port: u16) -> [String; 4] {
        let http = format!("http://127.0.0.1:{port}");
        let socks = format!("socks5://127.0.0.1:{port}");
        // Shell no_proxy syntax is independent of the app's network bypass list.
        [
            ("http_proxy", http.as_str()),
            ("https_proxy", http.as_str()),
            ("all_proxy", socks.as_str()),
            ("no_proxy", "localhost,127.0.0.1,::1"),
        ]
        .map(|(key, value)| match self {
            Self::Unix => format!("export {key}={value}"),
            Self::Cmd => format!("set {key}={value}"),
            Self::PowerShell => format!("$env:{key}=\"{value}\""),
        })
    }
}

pub(super) fn group(
    lang: Lang,
    platform: Platform,
    port: u16,
    other_shells_open: bool,
) -> NetworkSettingGroup {
    let text = |key| words(lang, &["settings", "advanced", key]);
    let mut hints = vec![text("tipSessionOnly")];
    if platform != Platform::Win {
        hints.push(text("tipPermanent"));
    }
    hints.push(text("tipDisable"));
    let mut rows = vec![Row {
        kind: Kind::Summary,
        title: text("envVarsLabel").into(),
        value: text("tipHttpPort")
            .replace("{{port}}", &port.to_string())
            .into(),
        description: hints.join(" ").into(),
        ..Row::default()
    }];
    for shell in SHELLS.into_iter().filter(|shell| shell.matches(platform)) {
        append(&mut rows, shell, lang, port);
    }
    let other_title = SHELLS
        .into_iter()
        .filter(|shell| !shell.matches(platform))
        .map(CommandShell::title)
        .collect::<Vec<_>>()
        .join(" · ");
    if !other_title.is_empty() {
        rows.push(Row {
            kind: Kind::Action,
            field: Field::ToggleTerminalShells,
            value: format!(
                "{} · {other_title}",
                words(
                    lang,
                    &[
                        "mobileConnections",
                        if other_shells_open {
                            "collapseDetails"
                        } else {
                            "more"
                        }
                    ]
                )
            )
            .into(),
            enabled: true,
            ..Row::default()
        });
    }
    if other_shells_open {
        for shell in SHELLS.into_iter().filter(|shell| !shell.matches(platform)) {
            append(&mut rows, shell, lang, port);
        }
    }
    super::group(text("terminalProxy"), rows)
}

fn append(rows: &mut Vec<Row>, shell: CommandShell, lang: Lang, port: u16) {
    for (index, command) in shell.commands(port).into_iter().enumerate() {
        rows.push(Row {
            kind: Kind::ReadOnly,
            field: Field::CopyTerminalProxy,
            title: (if index == 0 { shell.title() } else { "" }).into(),
            value: command.into(),
            copy_label: words(lang, &["common", "copy"]).into(),
            entry_id: format!("{}:{index}", shell.id()).into(),
            enabled: true,
            ..Row::default()
        });
    }
    rows.push(Row {
        kind: Kind::Action,
        field: Field::CopyTerminalProxy,
        entry_id: shell.id().into(),
        value: words(lang, &["settings", "advanced", "copyAllEnv"]).into(),
        enabled: true,
        ..Row::default()
    });
}

pub(super) fn copy(owner: &AppRuntime, stamp: &Stamp, id: &str) -> bool {
    let config = owner.config();
    let port = config.try_with_saved_commit(|saved| {
        (config.saved_revision() == stamp.revision).then(|| saved_proxy_port(saved))
    });
    matches!(port, Ok(Some(port)) if command(id, port).is_some_and(|text| {
        crate::slint_host::write_clipboard(&text).is_ok()
    }))
}

fn command(id: &str, port: u16) -> Option<String> {
    let (shell, index) = id
        .split_once(':')
        .map_or((id, None), |(shell, index)| (shell, Some(index)));
    let commands = SHELLS
        .into_iter()
        .find(|candidate| candidate.id() == shell)?
        .commands(port);
    match index {
        None => Some(commands.join("\n")),
        Some(index) => commands.into_iter().nth(index.parse().ok()?),
    }
}
