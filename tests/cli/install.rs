use super::*;

fn checkout(l: &Lab) -> PathBuf {
    let path = l.home.join("relay source");
    fs::create_dir_all(path.join("target/release")).unwrap();
    fs::create_dir(path.join("shell")).unwrap();
    symlink(RELAY, path.join("target/release/codex-relay")).unwrap();
    fs::copy(Path::new(ROOT).join("install.sh"), path.join("install.sh")).unwrap();
    fs::copy(
        Path::new(ROOT).join("shell/codex-relay.zsh"),
        path.join("shell/codex-relay.zsh"),
    )
    .unwrap();
    path
}
fn install(l: &Lab, action: &str, code: i32) -> String {
    run(
        l.command("/bin/zsh")
            .arg("-f")
            .arg(l.home.join("relay source/install.sh"))
            .arg(action),
        code,
    )
}
#[test]
fn independent_of_checkout_and_native_cli_is_untouched() {
    let l = Lab::new();
    let root = checkout(&l);
    let native = read(l.bin.join("codex"));
    install(&l, "--no-build", 0);
    install(&l, "--no-build", 0);
    install(&l, "check", 0);
    assert!(!l.home.join(".zshrc").exists());
    let relocated = l.home.join("moved");
    fs::rename(&root, &relocated).unwrap();
    for (args, needle) in [
        ("codex acc help", "Codex Relay"),
        ("codex acc ls", "READY"),
        ("codex --relay-version", "codex-relay "),
        ("command codex --version", "CLIENT 1"),
    ] {
        let out = run(
            l.command("/bin/zsh").args([
                "-fc",
                &format!("source \"$HOME/.local/bin/codex-relay.zsh\"; {args}"),
            ]),
            0,
        );
        assert!(out.contains(needle));
    }
    assert!(run(&mut l.command(l.bin.join("codex-acc-ls")), 0).contains("READY"));
    assert!(run(l.command(l.bin.join("codex-nosleep")).arg("--help"), 0).contains("sleep"));
    fs::rename(relocated, &root).unwrap();
    install(&l, "uninstall", 0);
    install(&l, "uninstall", 0);
    assert!(!l.bin.join("codex-relay").is_symlink());
    assert_eq!(read(l.bin.join("codex")), native);
    assert!(l.profile(1).is_dir() && l.profile(2).is_dir());
}
#[test]
fn refuse_a_conflict_before_making_changes() {
    let l = Lab::new();
    checkout(&l);
    let existing = l.bin.join("codex-relay.zsh");
    symlink("missing", &existing).unwrap();
    assert!(install(&l, "--no-build", 2).contains("Already exists"));
    assert_eq!(fs::read_link(&existing).unwrap(), PathBuf::from("missing"));
    assert!(!l.bin.join("codex-relay").is_symlink());
    install(&l, "check", 2);
}
#[test]
fn protect_modified_files_and_unrelated_links() {
    let l = Lab::new();
    checkout(&l);
    install(&l, "--no-build", 0);
    let shell = l.home.join(".local/lib/codex-relay/codex-relay.zsh");
    fs::write(&shell, "my changes").unwrap();
    install(&l, "check", 2);
    install(&l, "--no-build", 2);
    fs::remove_file(l.bin.join("codex-acc-ls")).unwrap();
    fs::write(l.bin.join("codex-acc-ls"), "other").unwrap();
    install(&l, "uninstall", 0);
    assert_eq!(read(l.bin.join("codex-acc-ls")), "other");
    assert_eq!(read(&shell), "my changes");
}
#[test]
fn migrate_links_from_an_older_checkout() {
    let l = Lab::new();
    let root = checkout(&l);
    for name in ["codex-relay", "codex-nosleep", "codex-acc-ls", "codex-tile"] {
        symlink(root.join("bin").join(name), l.bin.join(name)).unwrap();
    }
    symlink(
        root.join("shell/codex-relay.zsh"),
        l.bin.join("codex-relay.zsh"),
    )
    .unwrap();
    install(&l, "--no-build", 0);
    install(&l, "check", 0);
    assert!(!l.bin.join("codex-tile").is_symlink());
}
#[test]
fn existing_shell_function_can_use_the_same_binary() {
    let l = Lab::new();
    checkout(&l);
    install(&l, "--no-build", 0);
    let legacy = Path::new(ROOT).join("tests/fixtures/legacy.zsh");
    for (args, value) in [
        ("codex acc ls", "READY"),
        (
            "codex-acc-ls --accounts-dir \"$HOME/.codex-accounts\"",
            "READY",
        ),
        ("codex 2 web", "CLIENT 2"),
    ] {
        let out = run(
            l.command("/bin/zsh")
                .args(["-fc", &format!("source \"$1\"; {args}"), "test"])
                .arg(&legacy),
            0,
        );
        assert!(out.contains(value), "{out}");
    }
}
