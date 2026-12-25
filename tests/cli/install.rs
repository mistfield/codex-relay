use super::*;

fn checkout(l: &Lab) -> PathBuf {
    let path = l.home.join("relay source");
    fs::create_dir_all(path.join("target/release")).unwrap();
    symlink(RELAY, path.join("target/release/codex-relay")).unwrap();
    fs::copy(Path::new(ROOT).join("install.sh"), path.join("install.sh")).unwrap();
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
        ("codex-relay account help", "Codex Relay"),
        ("codex-relay account list", "READY"),
        ("codex-relay help account add", "codex-relay account add"),
        ("codex-relay --account 2", "CLIENT 2"),
        ("codex-relay nosleep", "SleepDisabled = No"),
        ("codex-relay --version", "codex-relay "),
        ("codex-relay --help", "codex-relay demo"),
        ("codex-relay demo", "Switching accounts"),
        ("codex-relay demo start", "Account 12 selected"),
        ("codex-relay demo queue", "Waiting for an account"),
        ("codex-relay nosleep --help", "codex-relay nosleep"),
        ("codex --version", "CLIENT 1"),
        ("codex acc ls", "CLIENT 1"),
        ("codex account list", "CLIENT 1"),
        ("codex --demo", "CLIENT 1"),
        ("codex demo", "CLIENT 1"),
    ] {
        let out = run(l.command("/bin/zsh").args(["-fc", args]), 0);
        assert!(out.contains(needle), "{args}: {out}");
    }
    for retired in ["codex-acc-ls", "codex-nosleep", "codex-relay.zsh"] {
        assert!(l.bin.join(retired).symlink_metadata().is_err());
    }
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
    let existing = l.bin.join("codex-relay");
    symlink("missing", &existing).unwrap();
    assert!(install(&l, "--no-build", 2).contains("Already exists"));
    assert_eq!(fs::read_link(&existing).unwrap(), PathBuf::from("missing"));
    assert!(!l.home.join(".local/lib/codex-relay").exists());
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
    for retired in [
        "codex-acc-ls",
        "codex-nosleep",
        "codex-relay.zsh",
        "codex-tile",
    ] {
        assert!(!l.bin.join(retired).is_symlink());
    }
}
#[test]
fn old_tabs_forward_to_the_original_cli_even_when_relay_is_misconfigured() {
    let l = Lab::new();
    checkout(&l);
    install(&l, "--no-build", 0);
    l.put(SETTINGS, "invalid");
    let legacy = Path::new(ROOT).join("tests/fixtures/legacy.zsh");
    for wrapper in [
        r#"source "$1""#,
        r#"codex() { "$HOME/.local/bin/codex-relay" -- "$@" }"#,
    ] {
        for args in [
            "",
            "acc ls",
            "acc rm -f 2",
            "account list",
            "account archive -f 2",
            "nosleep off",
            "resume --all",
            "demo",
            "demo queue",
            "--demo",
        ] {
            let out = run(
                l.command("/bin/zsh")
                    .args(["-fc", &format!("{wrapper}; codex {args}"), "test"])
                    .arg(&legacy),
                0,
            );
            assert!(out.contains("CLIENT 1"), "{out}");
            assert_eq!(
                &l.argv("1")[1..],
                args.split_whitespace().collect::<Vec<_>>()
            );
        }
    }
    assert!(l.profile(2).is_dir());
    assert!(l.activity("probes").is_empty());
}

#[test]
fn old_tabs_preserve_native_arguments_and_ignore_relay_client_overrides() {
    use std::os::unix::ffi::OsStrExt;

    let l = Lab::new();
    checkout(&l);
    install(&l, "--no-build", 0);
    let raw = std::ffi::OsStr::from_bytes(b"file-\xff");
    let mut shell = l.command("/bin/zsh");
    shell
        .args([
            "-fc",
            r#"codex() { "$HOME/.local/bin/codex-relay" -- "$@" }
               codex --image "$1" -- "" "a b""#,
            "test",
        ])
        .arg(raw)
        .env("CODEX_RELAY_CODEX_BIN", "/does/not/exist")
        .env("CLIENT_EXIT", "19");
    run(&mut shell, 19);
    let args = fs::read(l.home.join("args-1")).unwrap();
    assert!(args.ends_with(b"\0--image\0file-\xff\0--\0\0a b\0"));
    assert!(l.activity("probes").is_empty());
}

#[test]
fn upgrade_removes_only_verified_relay_helpers() {
    let l = Lab::new();
    checkout(&l);
    install(&l, "--no-build", 0);
    let lib = l.home.join(".local/lib/codex-relay");
    let old_script = lib.join("codex-relay.zsh");
    fs::write(&old_script, "old shell function").unwrap();
    let manifest = run(
        l.command("/usr/bin/shasum")
            .args(["-a", "256", "codex-relay", "codex-relay.zsh"])
            .current_dir(&lib),
        0,
    );
    fs::write(lib.join(".installed"), manifest).unwrap();
    symlink(&old_script, l.bin.join("codex-relay.zsh")).unwrap();
    symlink(lib.join("codex-relay"), l.bin.join("codex-acc-ls")).unwrap();
    symlink("unrelated", l.bin.join("codex-nosleep")).unwrap();
    let startup = l.home.join(".zshrc");
    fs::write(&startup, "export SOMETHING=unchanged").unwrap();
    let native = read(l.bin.join("codex"));
    install(&l, "--no-build", 0);
    install(&l, "check", 0);
    assert!(!old_script.exists());
    assert!(!l.bin.join("codex-acc-ls").is_symlink());
    assert!(!l.bin.join("codex-relay.zsh").is_symlink());
    assert_eq!(
        fs::read_link(l.bin.join("codex-nosleep")).unwrap(),
        Path::new("unrelated")
    );
    assert_eq!(read(startup), "export SOMETHING=unchanged");
    assert_eq!(read(l.bin.join("codex")), native);
}

#[test]
fn native_codex_keeps_the_personal_profile_when_relay_chooses_another() {
    let l = Lab::new();
    checkout(&l);
    install(&l, "--no-build", 0);
    l.settings(json!({"english_titles":true,"sandbox":"workspace-write","share_config":true}));
    let personal = l.profile(1).join("config.toml");
    let original = "model = \"personal-model\"\n";
    fs::write(&personal, original).unwrap();
    l.lock("1", json!({}));
    let out = run(
        l.command("/bin/zsh").args([
            "-fec",
            r#"
        codex "personal"
        codex-relay "automatic"
        codex resume --last
    "#,
        ]),
        0,
    );
    assert_eq!(l.activity("launches"), ["1", "2", "1"], "{out}");
    assert_eq!(&l.argv("1")[1..], ["resume", "--last"]);
    assert_eq!(l.argv("2").last().unwrap(), "automatic");
    assert!(!l.activity("probes").is_empty());
    assert_eq!(read(&personal), original);
    assert!(!personal.is_symlink());
    assert_eq!(
        fs::read_link(l.profile(2).join("config.toml")).unwrap(),
        personal
    );
    assert!(!l.profile(3).join("config.toml").exists());
}

#[test]
fn relay_uses_native_project_paths_and_resumes_on_the_owner() {
    let l = Lab::new();
    checkout(&l);
    install(&l, "--no-build", 0);
    let projects = l.home.join("Projects");
    let dir = projects.join("amanita");
    fs::create_dir(&dir).unwrap();
    l.log(2, SID2, "Studio", &dir);
    l.log(3, SID3, "Other project", &l.web);
    let out = run(
        l.command("/bin/zsh").current_dir(&projects).args([
            "-fec",
            r#"
            codex-relay -C amanita "Проверь файлы"
            codex-relay -C amanita resume --last
            print -r -- "$PWD"
        "#,
        ]),
        0,
    );
    let cwd = dir.to_str().unwrap();
    assert_eq!(l.argv("1"), [cwd, "-C", cwd, "Проверь файлы"]);
    assert_eq!(l.argv("2"), [cwd, "-C", cwd, "resume", SID2]);
    assert_eq!(l.activity("launches"), ["1", "2"]);
    assert_eq!(out.lines().last(), projects.to_str());
}
