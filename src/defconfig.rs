//! Buildroot defconfig / config fragment model.
//!
//! BR2_* config files are GNU-make-flavored: `KEY=y`, `KEY="str"`,
//! `KEY=123`, `KEY=path`, and `# KEY is not set` for unset bools.
//! This module parses fragments, resolves `source "file"` includes,
//! merges fragment stacks in order, and diffs configurations.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A single config entry.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigValue {
    /// `KEY=y` (bool enabled).
    Yes,
    /// `KEY=m`-style module value (BR2 rarely uses it but tolerate).
    Str(String),
    /// `# KEY is not set`.
    NotSet,
}

impl ConfigValue {
    pub fn is_set(&self) -> bool {
        !matches!(self, ConfigValue::NotSet)
    }
    /// Effective bool: y -> true, anything else stringy -> non-empty.
    pub fn truthy(&self) -> bool {
        match self {
            ConfigValue::Yes => true,
            ConfigValue::Str(s) => !s.is_empty() && s != "\"\"",
            ConfigValue::NotSet => false,
        }
    }
}

/// Parsed config: ordered map preserving file order of first occurrence.
#[derive(Debug, Clone, Default)]
pub struct DefConfig {
    /// insertion-ordered entries
    entries: Vec<(String, ConfigValue)>,
    index: BTreeMap<String, usize>,
}

impl DefConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn contains(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }
    pub fn get(&self, key: &str) -> Option<&ConfigValue> {
        self.index.get(key).map(|i| &self.entries[*i].1)
    }
    /// Bool query: `BR2_FOO=y` -> true; `# BR2_FOO is not set` -> false.
    pub fn enabled(&self, key: &str) -> bool {
        matches!(self.get(key), Some(ConfigValue::Yes))
            || matches!(self.get(key), Some(ConfigValue::Str(s)) if s == "y")
    }
    pub fn value(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(ConfigValue::Str(s)) => Some(s),
            _ => None,
        }
    }

    /// Set/replace a key (used by fragment merging).
    pub fn set(&mut self, key: &str, val: ConfigValue) {
        if let Some(&i) = self.index.get(key) {
            self.entries[i].1 = val;
        } else {
            self.index.insert(key.to_string(), self.entries.len());
            self.entries.push((key.to_string(), val));
        }
    }

    /// All entries in file order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ConfigValue)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Serialize back to defconfig format.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (k, v) in &self.entries {
            match v {
                ConfigValue::Yes => out.push_str(&format!("{k}=y\n")),
                ConfigValue::Str(s) => out.push_str(&format!("{k}={s}\n")),
                ConfigValue::NotSet => out.push_str(&format!("# {k} is not set\n")),
            }
        }
        out
    }
}

/// Parse one defconfig/fragment file's text.
pub fn parse(text: &str) -> DefConfig {
    let mut cfg = DefConfig::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        // `# KEY is not set`
        if let Some(rest) = line.strip_prefix('#') {
            let rest = rest.trim();
            if let Some(key) = rest.strip_suffix("is not set") {
                let key = key.trim();
                if !key.is_empty() {
                    cfg.set(key, ConfigValue::NotSet);
                }
            }
            continue;
        }
        // `source "file"` — recorded by caller via parse_with_sources
        if let Some(src) = parse_source(line) {
            // handled at higher level; store as pseudo-entry? skip here
            let _ = src;
            continue;
        }
        let Some(eq) = line.find('=') else { continue };
        let key = line[..eq].trim();
        let val = line[eq + 1..].trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let val = unquote(val);
        let v = if val == "y" {
            ConfigValue::Yes
        } else {
            ConfigValue::Str(val)
        };
        cfg.set(key, v);
    }
    cfg
}

/// `source "path"` or `source path`.
pub fn parse_source(line: &str) -> Option<String> {
    let line = line.trim();
    let rest = line.strip_prefix("source")?.trim_start();
    let rest = rest.trim_matches('"').trim_matches('\'');
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')) {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

/// Load a defconfig with `source` includes resolved relative to its dir.
/// Returns (config, included_files) for reproducibility tracking.
pub fn load_with_sources(path: &Path, depth: usize) -> std::io::Result<(DefConfig, Vec<PathBuf>)> {
    if depth > 8 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "source depth exceeded",
        ));
    }
    let text = std::fs::read_to_string(path)?;
    let mut cfg = DefConfig::new();
    let mut included = Vec::new();
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(src) = parse_source(line) {
            let p = if Path::new(&src).is_absolute() {
                PathBuf::from(&src)
            } else {
                base.join(&src)
            };
            let (sub, mut sub_inc) = load_with_sources(&p, depth + 1)?;
            for (k, v) in sub.iter() {
                cfg.set(k, v.clone());
            }
            included.push(p);
            included.append(&mut sub_inc);
            continue;
        }
        // inline parse for non-source lines
        for (k, v) in parse(line).iter() {
            cfg.set(k, v.clone());
        }
    }
    Ok((cfg, included))
}

/// Merge fragments in order — later fragments override earlier keys.
pub fn merge(fragments: &[DefConfig]) -> DefConfig {
    let mut out = DefConfig::new();
    for f in fragments {
        for (k, v) in f.iter() {
            out.set(k, v.clone());
        }
    }
    out
}

/// Diff two configs: keys changed/added/removed.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigDiff {
    pub changed: Vec<(String, ConfigValue, ConfigValue)>,
    pub added: Vec<(String, ConfigValue)>,
    pub removed: Vec<(String, ConfigValue)>,
}

impl ConfigDiff {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.added.is_empty() && self.removed.is_empty()
    }
}

/// `oldconfig`-style diff: what would change going old -> new.
pub fn diff(old: &DefConfig, new: &DefConfig) -> ConfigDiff {
    let mut d = ConfigDiff {
        changed: Vec::new(),
        added: Vec::new(),
        removed: Vec::new(),
    };
    for (k, v) in new.iter() {
        match old.get(k) {
            Some(ov) if ov == v => {}
            Some(ov) => d.changed.push((k.to_string(), ov.clone(), v.clone())),
            None => d.added.push((k.to_string(), v.clone())),
        }
    }
    for (k, v) in old.iter() {
        if !new.contains(k) {
            d.removed.push((k.to_string(), v.clone()));
        }
    }
    d
}

/// Package enablement queries used by `make menuconfig` logic.
pub fn packages_enabled(cfg: &DefConfig, prefix: &str) -> Vec<String> {
    cfg.iter()
        .filter(|(k, v)| k.starts_with(prefix) && matches!(v, ConfigValue::Yes))
        .map(|(k, _)| k.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "\
BR2_arm=y
BR2_TOOLCHAIN_EXTERNAL=y
# BR2_PACKAGE_HOST_QEMU is not set
BR2_TARGET_GENERIC_HOSTNAME=\"sigmaos\"
BR2_LINUX_KERNEL_VERSION=\"6.6.1\"
BR2_ROOTFS_POST_BUILD_SCRIPT=\"board/sigmaos/post-build.sh\"
";

    const FRAG: &str = "\
BR2_PACKAGE_HOST_QEMU=y
BR2_PACKAGE_MMC_UTILS=y
# BR2_TOOLCHAIN_EXTERNAL is not set
";

    #[test]
    fn parses_kinds() {
        let c = parse(BASE);
        assert!(c.enabled("BR2_arm"));
        assert!(matches!(
            c.get("BR2_PACKAGE_HOST_QEMU"),
            Some(ConfigValue::NotSet)
        ));
        assert_eq!(c.value("BR2_TARGET_GENERIC_HOSTNAME"), Some("sigmaos"));
        assert_eq!(c.value("BR2_LINUX_KERNEL_VERSION"), Some("6.6.1"));
        assert!(!c.enabled("BR2_PACKAGE_HOST_QEMU"));
    }

    #[test]
    fn fragment_merge_order() {
        let base = parse(BASE);
        let frag = parse(FRAG);
        let merged = merge(&[base, frag]);
        assert!(merged.enabled("BR2_PACKAGE_HOST_QEMU"));
        assert!(merged.enabled("BR2_PACKAGE_MMC_UTILS"));
        assert!(!merged.enabled("BR2_TOOLCHAIN_EXTERNAL"));
        // base keys preserved
        assert!(merged.enabled("BR2_arm"));
    }

    #[test]
    fn diff_reports_changes() {
        let a = parse(BASE);
        let b = parse(FRAG);
        let d = diff(&a, &b);
        assert!(!d.is_empty());
        assert!(d
            .changed
            .iter()
            .any(|(k, _, _)| k == "BR2_PACKAGE_HOST_QEMU"));
        assert!(d.added.iter().any(|(k, _)| k == "BR2_PACKAGE_MMC_UTILS"));
        assert!(d.removed.iter().any(|(k, _)| k == "BR2_arm"));
        assert!(diff(&a, &a).is_empty());
    }

    #[test]
    fn roundtrip_render() {
        let c = parse(BASE);
        let c2 = parse(&c.render());
        assert_eq!(c.len(), c2.len());
        for (k, v) in c.iter() {
            assert_eq!(c2.get(k), Some(v));
        }
    }

    #[test]
    fn packages_enabled_lists() {
        let c =
            parse("BR2_PACKAGE_A=y\nBR2_PACKAGE_B=y\n# BR2_PACKAGE_C is not set\nBR2_TARGET_X=y\n");
        let pkgs = packages_enabled(&c, "BR2_PACKAGE_");
        assert_eq!(pkgs, vec!["BR2_PACKAGE_A", "BR2_PACKAGE_B"]);
    }

    #[test]
    fn source_include_resolution() {
        let dir = std::env::temp_dir().join(format!("br2-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("base.cfg"), "BR2_x=y\n").unwrap();
        let main = dir.join("defconfig");
        std::fs::write(&main, "source \"base.cfg\"\nBR2_y=y\n").unwrap();
        let (cfg, inc) = load_with_sources(&main, 0).unwrap();
        assert!(cfg.enabled("BR2_x"));
        assert!(cfg.enabled("BR2_y"));
        assert_eq!(inc.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
