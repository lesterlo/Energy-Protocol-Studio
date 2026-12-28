use std::{fs, path::Path, process::Command};

pub fn resolve(root: &Path, base: &str) -> String {
    // A source archive may be unpacked inside an unrelated Git checkout.
    if root.join(".git").exists() {
        return checkout_version(root, base).unwrap_or_else(|| base.to_owned());
    }
    let file = root.join("BUILD_VERSION");
    if file.exists() {
        watch(&file);
        if let Ok(version) = fs::read_to_string(file)
            && valid_archive(version.trim(), base)
        {
            return version.trim().to_owned();
        }
    }
    base.to_owned()
}

fn valid_archive(version: &str, base: &str) -> bool {
    let version = version.strip_suffix(".dirty").unwrap_or(version);
    let Some((count, sha)) = version
        .strip_prefix(base)
        .and_then(|v| v.strip_prefix('+'))
        .and_then(|v| v.split_once(".g"))
    else {
        return false;
    };
    decimal(count)
        && sha.len() == 8
        && sha
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn decimal(s: &str) -> bool {
    !s.is_empty() && (s == "0" || !s.starts_with('0')) && s.bytes().all(|b| b.is_ascii_digit())
}

fn release_tag(tag: &str) -> bool {
    let Some(version) = tag.strip_prefix('v') else {
        return false;
    };
    version.split('.').count() == 3 && version.split('.').all(decimal)
}

fn watch(path: &Path) {
    // A path with a newline cannot be represented in Cargo's line protocol.
    if let Some(s) = path.to_str().filter(|s| !s.contains(['\n', '\r'])) {
        println!("cargo::rerun-if-changed={s}");
    }
}

fn checkout_version(root: &Path, base: &str) -> Option<String> {
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(root)
            .args(["--no-optional-locks", "--git-dir=.git", "--work-tree=."])
            .args(args)
            .output()
            .ok()?;
        output.status.success().then(|| {
            String::from_utf8_lossy(&output.stdout)
                .trim_end_matches(['\n', '\r'])
                .to_owned()
        })
    };

    // Linked worktrees keep HEAD and index locally but share refs and history.
    let local = root.join(git(&["rev-parse", "--git-dir"])?);
    let common = root.join(git(&["rev-parse", "--git-common-dir"])?);
    watch(&local.join("HEAD"));
    watch(&local.join("index"));
    watch(&common.join("refs"));
    for file in ["packed-refs", "shallow"] {
        let path = common.join(file);
        if path.exists() {
            watch(&path);
        }
    }
    for path in git(&["ls-files", "-z"])?.split_terminator('\0') {
        watch(&root.join(path));
    }

    let head = git(&["rev-parse", "--verify", "HEAD"])?;
    let sha = head.get(..8)?;
    let status = git(&[
        "status",
        "--porcelain",
        "-uno",
        "--ignore-submodules=untracked",
    ])?;
    let dirty = if status.is_empty() { "" } else { ".dirty" };
    if git(&["rev-parse", "--is-shallow-repository"])? == "true" {
        return Some(format!("{base}+g{sha}{dirty}"));
    }

    // Git's glob patterns alone also match prerelease and malformed tags.
    let tags = git(&["tag", "--merged", "HEAD", "--list", "v*"])?;
    let mut nearest = None;
    for tag in tags.lines().filter(|tag| release_tag(tag)) {
        let distance = git(&["rev-list", "--count", &format!("refs/tags/{tag}..HEAD")])?
            .parse::<u64>()
            .ok()?;
        nearest = Some(distance.min(nearest.unwrap_or(distance)));
        if distance == 0 {
            break;
        }
    }
    let count = match nearest {
        Some(distance) => distance.to_string(),
        None => git(&["rev-list", "--count", "HEAD"])?,
    };
    Some(format!("{base}+{count}.g{sha}{dirty}"))
}
