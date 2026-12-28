//! Kurogane's installer image, which stands in for the community's Debian one, and what an
//! install script can do in it without root. `deploy/installer` builds the image from the same
//! list of packages.

const VERSION: &str = include_str!("../../../../deploy/installer/VERSION");
const PACKAGES: &str = include_str!("../../../../deploy/installer/packages.txt");

/// The community images it replaces: Debian 13 with the same tools, run as root by default.
const REPLACED: [&str; 2] = [
    "ghcr.io/parkervcp/installers:debian",
    "ghcr.io/pelican-eggs/installers:debian",
];
/// How many missing packages are named.
const MAX_NAMED: usize = 20;

pub(super) fn image() -> String {
    format!("ghcr.io/sinnafuls/kurogane-installer:{}", VERSION.trim())
}

pub(super) fn replaces(image: &str) -> bool {
    REPLACED.contains(&image)
}

/// Why a script may need root in the image, in sentences. Nothing where it installs only what
/// the image holds. This reads the shell roughly: what it is not sure of, it says.
pub(super) fn needs_root(script: &str) -> Option<String> {
    let mut found = Found::default();
    let commands = commands(script, &mut found);
    for command in &commands {
        found.take(command);
    }
    let mut sentences = Vec::new();
    if !found.other.is_empty() {
        sentences.push(format!(
            "The script {}, which fails without root.",
            found.other.join(", ")
        ));
    }
    if found.unclear {
        sentences.push(
            "What the script installs cannot be read from it for certain, because of variables, \
             command substitution or the like. Check it."
                .into(),
        );
    }
    if !found.missing.is_empty() {
        let more = found.missing.len().saturating_sub(MAX_NAMED);
        found.missing.truncate(MAX_NAMED);
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        sentences.push(format!(
            "Not in the installer image: {}{more}.",
            found.missing.join(", ")
        ));
    }
    if sentences.is_empty() {
        return None;
    }
    sentences.insert(0, "An import never turns root on.".into());
    Some(sentences.join(" "))
}

#[derive(Default)]
struct Word {
    text: String,
    /// Holds a variable or a substitution, so that its value is not known.
    expands: bool,
}

/// A simple command and the files it redirects its output to.
#[derive(Default)]
struct Command {
    words: Vec<Word>,
    writes: Vec<String>,
}

#[derive(Default)]
struct Found {
    missing: Vec<String>,
    /// What else needs root, as the rest of "The script …".
    other: Vec<String>,
    unclear: bool,
}

fn names_apt(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .any(|word| word == "apt" || word == "apt-get")
}

fn listed(spec: &str) -> bool {
    let has = |name: &str| PACKAGES.lines().any(|package| package == name);
    has(spec)
        || spec
            .rsplit_once(':')
            .is_some_and(|(name, arch)| matches!(arch, "amd64" | "native" | "any") && has(name))
}

impl Found {
    fn other(&mut self, what: impl Into<String>) {
        let what = what.into();
        if !self.other.contains(&what) {
            self.other.push(what);
        }
    }

    fn take(&mut self, command: &Command) {
        if command.writes.iter().any(|path| path.starts_with("/etc/")) {
            self.other("writes under /etc");
        }
        let mut words = command.words.as_slice();
        // What stands before the program's name.
        while let Some((first, rest)) = words.split_first() {
            let assignment = first.text.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            });
            let keyword = matches!(
                first.text.as_str(),
                "if" | "then"
                    | "else"
                    | "elif"
                    | "while"
                    | "until"
                    | "do"
                    | "!"
                    | "{"
                    | "time"
                    | "exec"
                    | "nohup"
                    | "env"
                    | "sudo"
            );
            if !assignment && !keyword {
                break;
            }
            words = rest;
        }
        let Some((program, arguments)) = words.split_first() else {
            return;
        };
        let has = |wanted: &[&str]| arguments.iter().any(|w| wanted.contains(&w.text.as_str()));
        match program.text.as_str() {
            "apt" | "apt-get" => self.apt(&program.text, arguments),
            "echo" | "printf" | "which" | "type" | "hash" | ":" => {}
            "command" if has(&["-v", "-V"]) => {}
            "dpkg" => {
                let adds = arguments
                    .iter()
                    .position(|w| w.text == "--add-architecture");
                if let Some(at) = adds
                    && arguments.get(at + 1).is_none_or(|w| w.text != "i386")
                {
                    self.other("adds another architecture with dpkg");
                }
                if has(&[
                    "-i",
                    "--install",
                    "-r",
                    "--remove",
                    "-P",
                    "--purge",
                    "--configure",
                ]) {
                    self.other("changes packages with dpkg");
                }
            }
            "tee" => {
                if arguments.iter().any(|w| w.text.starts_with("/etc/")) {
                    self.other("writes under /etc");
                }
            }
            name @ ("apk" | "dnf" | "yum" | "aptitude" | "apt-key" | "add-apt-repository"
            | "apt-add-repository") => self.other(format!("uses {name}")),
            "/usr/bin/apt" | "/usr/bin/apt-get" | "/bin/apt" | "/bin/apt-get" => {
                self.other(format!("calls {} by its path", program.text));
            }
            name => {
                let runs_text = matches!(name, "bash" | "sh" | "eval" | "su");
                let hidden = arguments.iter().any(|w| {
                    matches!(w.text.as_str(), "apt" | "apt-get")
                        || (runs_text && names_apt(&w.text))
                });
                // Such as `$MANAGER install`.
                let unnamed = program.expands && has(&["install"]);
                self.unclear |= hidden || unnamed;
            }
        }
    }

    fn apt(&mut self, tool: &str, arguments: &[Word]) {
        let mut words = Vec::new();
        let mut arguments = arguments.iter();
        while let Some(word) = arguments.next() {
            let text = word.text.as_str();
            let Some(flags) = text.strip_prefix('-') else {
                words.push(word);
                continue;
            };
            // A group of letters whose last one takes the next word.
            let letters = !flags.starts_with('-') && flags.chars().all(|c| c.is_ascii_alphabetic());
            if text.starts_with("--target-release")
                || text.starts_with("--default-release")
                || flags.starts_with('t')
                || (letters && flags.ends_with('t'))
            {
                self.other("asks for packages from a particular release");
                return;
            }
            if matches!(text, "--option" | "--config-file")
                || (letters && flags.ends_with(['o', 'c', 'a']))
            {
                arguments.next();
            }
        }
        let Some((command, names)) = words.split_first() else {
            return;
        };
        if command.expands {
            self.unclear = true;
            return;
        }
        match command.text.as_str() {
            "update" | "clean" | "autoclean" | "list" | "show" | "search" | "policy"
            | "download" => {}
            "autoremove" if names.is_empty() => {}
            "install" | "upgrade" | "full-upgrade" | "dist-upgrade" => {
                for name in names {
                    let plain = name
                        .text
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "+-.:=~_/".contains(c));
                    if name.expands || !plain {
                        self.unclear = true;
                    } else if !listed(&name.text) && !self.missing.contains(&name.text) {
                        self.missing.push(name.text.clone());
                    }
                }
            }
            other => self.other(format!("runs {tool} {other}")),
        }
    }
}

/// The simple commands of a script, without comments and here-documents.
fn commands(script: &str, found: &mut Found) -> Vec<Command> {
    let mut chars = script.chars().peekable();
    let mut commands = Vec::new();
    let mut command = Command::default();
    let mut word: Option<Word> = None;
    // Whether the next word is where output goes (true) or input comes from (false).
    let mut redirect: Option<bool> = None;
    // The ends of the here-documents that start after this line.
    let mut documents: Vec<String> = Vec::new();

    fn end_word(word: &mut Option<Word>, redirect: &mut Option<bool>, command: &mut Command) {
        let Some(word) = word.take() else { return };
        match redirect.take() {
            Some(true) => command.writes.push(word.text),
            Some(false) => {}
            None => command.words.push(word),
        }
    }

    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next().filter(|next| *next != '\n') {
                    word.get_or_insert_default().text.push(next);
                }
            }
            '\'' | '"' => {
                let word = word.get_or_insert_default();
                let mut quoted = String::new();
                let mut closed = false;
                while let Some(next) = chars.next() {
                    if next == c {
                        closed = true;
                        break;
                    }
                    if c == '"' && next == '\\' {
                        quoted.extend(chars.next());
                        continue;
                    }
                    word.expands |= c == '"' && matches!(next, '$' | '`');
                    quoted.push(next);
                }
                let substitutes = c == '"' && (quoted.contains("$(") || quoted.contains('`'));
                // A probe such as `$(command -v apt)` installs nothing.
                let changes = ["install", "upgrade", "remove", "purge"]
                    .iter()
                    .any(|verb| quoted.contains(verb));
                found.unclear |= names_apt(&quoted) && (!closed || (substitutes && changes));
                word.text.push_str(&quoted);
            }
            '#' if word.is_none() => while chars.next_if(|next| *next != '\n').is_some() {},
            ' ' | '\t' => end_word(&mut word, &mut redirect, &mut command),
            '<' | '>' => {
                if word
                    .as_ref()
                    .is_some_and(|w| w.text.chars().all(|c| c.is_ascii_digit()))
                {
                    word = None;
                }
                end_word(&mut word, &mut redirect, &mut command);
                if c == '<' && chars.next_if_eq(&'<').is_some() {
                    if chars.next_if_eq(&'<').is_some() {
                        redirect = Some(false);
                        continue;
                    }
                    let mut end = String::new();
                    while chars.next_if(|n| matches!(n, '-' | ' ' | '\t')).is_some() {}
                    while let Some(next) = chars.next_if(|n| !" \t\n;|&<>()".contains(*n)) {
                        if !matches!(next, '\'' | '"' | '\\') {
                            end.push(next);
                        }
                    }
                    documents.push(end);
                } else {
                    while chars.next_if(|n| matches!(n, '>' | '&' | '|')).is_some() {}
                    redirect = Some(c == '>');
                }
            }
            '\n' | ';' | '|' | '&' | '(' | ')' | '`' => {
                // `$(…)` and backquotes stand for a value of the command they are in.
                if c == '`' || (c == '(' && word.as_ref().is_some_and(|w| w.text.ends_with('$'))) {
                    word.get_or_insert_default().expands = true;
                }
                end_word(&mut word, &mut redirect, &mut command);
                redirect = None;
                commands.push(std::mem::take(&mut command));
                if c == '\n' {
                    for end in documents.drain(..) {
                        let mut line = String::new();
                        loop {
                            let next = chars.next();
                            if let Some(next) = next.filter(|next| *next != '\n') {
                                line.push(next);
                                continue;
                            }
                            if line.trim_start_matches('\t') == end {
                                break;
                            }
                            // It may be fed to a shell.
                            found.unclear |= names_apt(&line);
                            line.clear();
                            if next.is_none() {
                                break;
                            }
                        }
                    }
                }
            }
            _ => {
                let word = word.get_or_insert_default();
                word.expands |= c == '$';
                word.text.push(c);
            }
        }
    }
    end_word(&mut word, &mut redirect, &mut command);
    commands.push(command);
    commands
}
