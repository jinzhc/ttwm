// build.rs — 编译期版本戳：把 git 短哈希注入 TTWM_COMMIT。
// tag 构建 = tag 所指提交；main 构建 = 构建时 HEAD。无 .git（源码包构建）
// 记 "unknown"，不阻断打包。用户上报问题 → tooltip/菜单/日志即知版本与提交
// （2027-01-01 用户需求）。
use std::process::Command;

fn main() {
    // .git 内任何变化（commit 会更新 refs/HEAD/index/logs）都重跑版本戳
    println!("cargo:rerun-if-changed=.git");
    let commit = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=TTWM_COMMIT={commit}");
}
