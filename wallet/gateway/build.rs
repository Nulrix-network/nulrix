use std::process::Command;

fn git_commit() -> String {
    let output = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output();
    match output {
        Ok(out) if out.status.success() => {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()) {
                return s.to_ascii_lowercase();
            }
            "unknown".to_string()
        }
        _ => "unknown".to_string(),
    }
}

fn main() {
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--git-path", "HEAD"])
        .output()
        && out.status.success()
    {
        let head = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !head.is_empty() && head != "../../.git/HEAD" {
            println!("cargo:rerun-if-changed={head}");
        }
    }

    let commit = git_commit();
    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_string());
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "unknown".to_string());

    println!("cargo:rustc-env=TC_GIT_COMMIT={commit}");
    println!("cargo:rustc-env=TC_BUILD_TARGET={target}");
    println!("cargo:rustc-env=TC_BUILD_PROFILE={profile}");
}
