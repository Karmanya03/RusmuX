pub struct QuickAction {
    pub title: &'static str,
    pub detail: &'static str,
    pub program: &'static str,
    pub args: &'static [&'static str],
}

pub const QUICK_ACTIONS: &[QuickAction] = &[
    QuickAction {
        title: "Check Rust formatting",
        detail: "cargo fmt --all -- --check",
        program: "cargo",
        args: &["fmt", "--all", "--", "--check"],
    },
    QuickAction {
        title: "Run strict Clippy",
        detail: "cargo clippy --all-targets --locked -- -D warnings",
        program: "cargo",
        args: &[
            "clippy",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
    },
    QuickAction {
        title: "Run Rust tests",
        detail: "cargo test --locked",
        program: "cargo",
        args: &["test", "--locked"],
    },
    QuickAction {
        title: "Audit Rust dependencies",
        detail: "cargo audit (requires cargo-audit)",
        program: "cargo",
        args: &["audit"],
    },
    QuickAction {
        title: "Review Git working tree",
        detail: "git status --short --branch",
        program: "git",
        args: &["status", "--short", "--branch"],
    },
    QuickAction {
        title: "Check whitespace errors",
        detail: "git diff --check",
        program: "git",
        args: &["diff", "--check"],
    },
];
