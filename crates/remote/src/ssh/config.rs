//! A reader for `~/.ssh/config`: the options FirstLook needs, resolved the
//! way OpenSSH does (first value wins; `Host` patterns with `*`, `?`, `!`).

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// `Host` patterns; empty for options before the first `Host` line.
    pub patterns: Vec<String>,
    pub options: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct HostConfig {
    /// What the user typed (alias).
    pub alias: String,
    pub hostname: String,
    pub user: String,
    pub port: u16,
    pub identity_files: Vec<PathBuf>,
    pub identities_only: bool,
    pub proxy_jump: Option<String>,
    pub known_hosts: Vec<PathBuf>,
    /// Options FirstLook does not act on but notes (e.g. ControlMaster).
    pub ignored: Vec<String>,
}

/// Parse config text; `Include` files are read relative to `ssh_dir`.
pub fn parse(text: &str, ssh_dir: &Path) -> Vec<Block> {
    let mut blocks = vec![Block {
        patterns: vec![],
        options: vec![],
    }];
    parse_into(text, ssh_dir, &mut blocks, 0);
    blocks
}

fn parse_into(text: &str, ssh_dir: &Path, blocks: &mut Vec<Block>, depth: usize) {
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // "Key value", "Key=value" or "Key = value".
        let (key, value) = match line.find(|c: char| c.is_whitespace() || c == '=') {
            Some(i) => {
                let rest = line[i..]
                    .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
                    .trim();
                (line[..i].to_ascii_lowercase(), unquote(rest))
            }
            None => continue,
        };
        match key.as_str() {
            "host" => blocks.push(Block {
                patterns: value.split_whitespace().map(str::to_string).collect(),
                options: vec![],
            }),
            // `Match` blocks are not evaluated; their options never apply.
            "match" => blocks.push(Block {
                patterns: vec!["!*".into()],
                options: vec![],
            }),
            "include" if depth < 8 => {
                for pat in value.split_whitespace() {
                    let p = expand_tilde(pat);
                    let p = if p.is_absolute() { p } else { ssh_dir.join(p) };
                    for f in glob_simple(&p) {
                        if let Ok(t) = std::fs::read_to_string(&f) {
                            parse_into(&t, ssh_dir, blocks, depth + 1);
                        }
                    }
                }
            }
            _ => {
                if let Some(b) = blocks.last_mut() {
                    b.options.push((key, value));
                }
            }
        }
    }
}

fn unquote(s: &str) -> String {
    s.trim_matches('"').to_string()
}

/// Expand `*` in the file name part of an Include path.
fn glob_simple(p: &Path) -> Vec<PathBuf> {
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !name.contains('*') && !name.contains('?') {
        return vec![p.to_path_buf()];
    }
    let dir = p.parent().unwrap_or(Path::new("."));
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|f| {
                    f.file_name()
                        .is_some_and(|n| wildcard(&name, &n.to_string_lossy()))
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// OpenSSH wildcard match (`*`, `?`), case-insensitive.
pub fn wildcard(pattern: &str, text: &str) -> bool {
    fn rec(p: &[u8], t: &[u8]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some(b'*'), _) => rec(&p[1..], t) || (!t.is_empty() && rec(p, &t[1..])),
            (Some(b'?'), Some(_)) => rec(&p[1..], &t[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => rec(&p[1..], &t[1..]),
            _ => false,
        }
    }
    rec(pattern.as_bytes(), text.as_bytes())
}

fn block_matches(patterns: &[String], host: &str) -> bool {
    if patterns.is_empty() {
        return true;
    }
    let mut any = false;
    for p in patterns {
        if let Some(neg) = p.strip_prefix('!') {
            if wildcard(neg, host) {
                return false;
            }
        } else if wildcard(p, host) {
            any = true;
        }
    }
    any
}

fn expand_tilde(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        home_dir().join(rest)
    } else if s == "~" {
        home_dir()
    } else {
        PathBuf::from(s)
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn local_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "user".into())
}

fn tokens(s: &str, host: &str, hostname: &str, user: &str, port: u16) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('h') => out.push_str(hostname),
            Some('n') => out.push_str(host),
            Some('r') => out.push_str(user),
            Some('u') => out.push_str(&local_user()),
            Some('p') => out.push_str(&port.to_string()),
            Some('d') => out.push_str(&home_dir().to_string_lossy()),
            Some('%') => out.push('%'),
            Some(o) => {
                out.push('%');
                out.push(o);
            }
            None => out.push('%'),
        }
    }
    out
}

/// Resolve the options for `target`, which may be `user@host:port`.
pub fn resolve(blocks: &[Block], target: &str) -> HostConfig {
    let (user_part, rest) = match target.rsplit_once('@') {
        Some((u, h)) => (Some(u.to_string()), h),
        None => (None, target),
    };
    let (alias, port_part) = match rest.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => {
            (h.to_string(), p.parse().ok())
        }
        _ => (rest.to_string(), None),
    };
    let first = |key: &str| -> Option<String> {
        blocks
            .iter()
            .filter(|b| block_matches(&b.patterns, &alias))
            .flat_map(|b| b.options.iter())
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    let hostname_raw = first("hostname").unwrap_or_else(|| alias.clone());
    let hostname = tokens(&hostname_raw, &alias, &alias, "", 0);
    let user = user_part
        .or_else(|| first("user"))
        .unwrap_or_else(local_user);
    let port = port_part
        .or_else(|| first("port").and_then(|p| p.parse().ok()))
        .unwrap_or(22);
    let identities_only = first("identitiesonly").is_some_and(|v| v.eq_ignore_ascii_case("yes"));
    let proxy_jump = first("proxyjump").filter(|v| !v.eq_ignore_ascii_case("none"));
    // All IdentityFile lines apply (OpenSSH tries each).
    let identity_files: Vec<PathBuf> = blocks
        .iter()
        .filter(|b| block_matches(&b.patterns, &alias))
        .flat_map(|b| b.options.iter())
        .filter(|(k, _)| k == "identityfile")
        .map(|(_, v)| expand_tilde(&tokens(v, &alias, &hostname, &user, port)))
        .collect();
    let mut known_hosts = vec![home_dir().join(".ssh").join("known_hosts")];
    if let Some(k) = first("userknownhostsfile") {
        known_hosts = k
            .split_whitespace()
            .map(|p| expand_tilde(&tokens(p, &alias, &hostname, &user, port)))
            .collect();
    }
    let ignored = [
        "controlmaster",
        "controlpath",
        "controlpersist",
        "proxycommand",
        "forwardx11",
    ]
    .iter()
    .filter(|k| first(k).is_some())
    .map(|k| k.to_string())
    .collect();
    HostConfig {
        alias,
        hostname,
        user,
        port,
        identity_files,
        identities_only,
        proxy_jump,
        known_hosts,
        ignored,
    }
}

/// Concrete host aliases (no wildcards) for a picker.
pub fn aliases(blocks: &[Block]) -> Vec<String> {
    let mut v: Vec<String> = blocks
        .iter()
        .flat_map(|b| b.patterns.iter())
        .filter(|p| !p.contains('*') && !p.contains('?') && !p.starts_with('!'))
        .cloned()
        .collect();
    v.dedup();
    v
}

/// Read `~/.ssh/config` (empty when absent).
pub fn load_user_config() -> Vec<Block> {
    let dir = home_dir().join(".ssh");
    let text = std::fs::read_to_string(dir.join("config")).unwrap_or_default();
    parse(&text, &dir)
}

/// Default identity files OpenSSH tries.
pub fn default_identities() -> Vec<PathBuf> {
    let d = home_dir().join(".ssh");
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .iter()
        .map(|n| d.join(n))
        .filter(|p| p.exists())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const YCRC: &str = r#"
# Example from YCRC's documentation
Host *.ycrc.yale.edu bouchet milgram misha
    User NETID
    #ForwardX11 yes
    #ControlMaster auto
    #ControlPath /tmp/%h_%p_%r
    #ControlPersist 2h
Host bouchet milgram misha
    HostName %h.ycrc.yale.edu

Host lab-*
    User=alice
    Port 2200
    IdentityFile ~/.ssh/lab_%h
    ProxyJump gateway.example.org
Host !lab-secret lab-*
    IdentitiesOnly yes
Host *
    IdentityFile ~/.ssh/id_ed25519
    ServerAliveInterval 60
"#;

    #[test]
    fn ycrc_example() {
        let b = parse(YCRC, Path::new("/nonexistent"));
        let c = resolve(&b, "bouchet");
        assert_eq!(c.hostname, "bouchet.ycrc.yale.edu");
        assert_eq!(c.user, "NETID");
        assert_eq!(c.port, 22);
        assert!(c.identity_files[0].ends_with(".ssh/id_ed25519"));
        assert!(c.ignored.is_empty(), "commented options are not read");
        let c = resolve(&b, "bouchet.ycrc.yale.edu");
        assert_eq!(
            (c.hostname.as_str(), c.user.as_str()),
            ("bouchet.ycrc.yale.edu", "NETID")
        );
        assert!(aliases(&b).contains(&"bouchet".to_string()));
        assert!(!aliases(&b).iter().any(|a| a.contains('*')));
    }

    #[test]
    fn patterns_tokens_and_overrides() {
        let b = parse(YCRC, Path::new("/nonexistent"));
        let c = resolve(&b, "lab-gpu");
        assert_eq!((c.user.as_str(), c.port), ("alice", 2200));
        assert!(c.identity_files[0].ends_with(".ssh/lab_lab-gpu"));
        assert_eq!(c.identity_files.len(), 2);
        assert_eq!(c.proxy_jump.as_deref(), Some("gateway.example.org"));
        assert!(c.identities_only);
        assert!(!resolve(&b, "lab-secret").identities_only);
        // user@host:port on the command line wins.
        let c = resolve(&b, "bob@lab-gpu:2222");
        assert_eq!(
            (c.user.as_str(), c.port, c.hostname.as_str()),
            ("bob", 2222, "lab-gpu")
        );
    }

    #[test]
    fn wildcards() {
        assert!(wildcard("*.yale.edu", "bouchet.ycrc.yale.edu"));
        assert!(wildcard("node??", "node07"));
        assert!(!wildcard("node??", "node7"));
        assert!(wildcard("BOUCHET", "bouchet"));
    }

    #[test]
    fn includes() {
        let dir = std::env::temp_dir().join(format!("fl-ssh-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("conf.d")).unwrap();
        std::fs::write(
            dir.join("conf.d/a.conf"),
            "Host inc\n  HostName included.example\n",
        )
        .unwrap();
        let b = parse("Include conf.d/*.conf\nHost other\n  User x\n", &dir);
        assert_eq!(resolve(&b, "inc").hostname, "included.example");
        let _ = std::fs::remove_dir_all(dir);
    }
}
