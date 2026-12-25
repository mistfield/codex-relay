//! History and attachments must remain stable across repeated continuations.
use super::*;

fn continue_from(l: &Lab, previous: &str, profile: &str) -> String {
    l.run_pinned(profile, &["resume", previous], 0);
    l.argv(profile).pop().unwrap()
}

fn store_child(l: &Lab, instruction: &str) {
    fs::write(
        l.rollout(2, SID2),
        records(&[meta(SID2, &l.web), user(instruction), user("CHILD_REQUEST")]),
    )
    .unwrap();
}

fn child_note(l: &Lab) -> PathBuf {
    l.notes()
        .into_iter()
        .find(|p| read(p).contains("CHILD_REQUEST"))
        .unwrap()
}

#[test]
fn continuing_an_older_branch_does_not_change_the_child() {
    let l = Lab::new();
    l.shared();
    let original = l.log(1, SID1, "Design", &l.web);
    let instruction = continue_from(&l, SID1, "2");
    let first_note = l.notes().pop().unwrap();
    assert!(read(&first_note).contains("Sample request"));
    store_child(&l, &instruction);
    let mut file = fs::OpenOptions::new().append(true).open(original).unwrap();
    writeln!(file, "{}", user("ONLY_ON_ORIGINAL_BRANCH")).unwrap();
    drop(file);
    continue_from(&l, SID2, "3");
    let note = read(child_note(&l));
    assert!(note.contains("Sample request") || note.contains(first_note.to_str().unwrap()));
    assert!(
        !note.contains("ONLY_ON_ORIGINAL_BRANCH"),
        "Late changes to the original reached the child"
    );
}

#[test]
fn control_native_fork_keeps_only_its_original_prefix() {
    let l = Lab::new();
    l.shared();
    let root = records(&[meta(SID1, &l.web), user("Sample request")]);
    let mut child = meta(SID2, &l.web);
    child["payload"]["history_base"] = json!({"thread_id":SID1,"end_byte_offset":root.len()});
    fs::write(
        l.rollout(1, SID1),
        root + &records(&[user("ONLY_ON_ORIGINAL_BRANCH")]),
    )
    .unwrap();
    fs::write(l.rollout(2, SID2), records(&[child, user("CHILD_REQUEST")])).unwrap();
    continue_from(&l, SID2, "3");
    let note = read(child_note(&l));
    assert!(note.contains("Sample request"));
    assert!(!note.contains("ONLY_ON_ORIGINAL_BRANCH"));
}

// The two tiny GIF fixtures are 1x1 with different palettes.
const PIXEL:&[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00;";
fn check_image(replaced: bool, embedded: bool) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let l = Lab::new();
    l.shared();
    let image = l.home.join("clip.gif");
    fs::write(&image, PIXEL).unwrap();
    let mut msg = user("");
    let source = if embedded {
        json!({"type":"image","url":format!("data:image/gif;base64,{}",STANDARD.encode(PIXEL))})
    } else {
        json!({"type":"local_image","path":image})
    };
    msg["payload"]["item"]["content"] = json!([source,{"type":"text","text":"Check [Image #1]"}]);
    fs::write(l.rollout(1, SID1), records(&[meta(SID1, &l.web), msg])).unwrap();
    let instruction = continue_from(&l, SID1, "2");
    let first_note = l.notes().pop().unwrap();
    let first = first_note.with_file_name(format!("image-{SID1}-1.gif"));
    assert_eq!(fs::read(&first).unwrap(), PIXEL);
    store_child(&l, &instruction);
    let mut newer = PIXEL.to_vec();
    newer[13] = 255;
    if replaced {
        fs::write(&image, &newer).unwrap();
    } else {
        fs::remove_file(&image).unwrap();
    }
    continue_from(&l, SID2, "3");
    let folder = child_note(&l);
    let second = folder.with_file_name(format!("image-{SID1}-1.gif"));
    let note = read(folder);
    assert_eq!(fs::read(&first).unwrap(), PIXEL);
    let second_bytes = fs::read(&second).ok();
    assert_ne!(
        second_bytes.as_deref(),
        Some(newer.as_slice()),
        "Previous image was replaced with an unrelated file"
    );
    let linked =
        note.contains(first_note.to_str().unwrap()) || note.contains(first.to_str().unwrap());
    let copied = note.contains(second.to_str().unwrap()) && second_bytes.as_deref() == Some(PIXEL);
    assert!(
        copied || linked,
        "No usable reference to the original saved image, marked unavailable: {}",
        note.contains("вложение недоступно")
    );
}

#[test]
fn a_saved_image_survives_the_clipboard_file_disappearing() {
    check_image(false, false)
}
#[test]
fn a_reused_clipboard_path_does_not_replace_saved_image_bytes() {
    check_image(true, false)
}
#[test]
fn control_embedded_image_survives() {
    check_image(false, true)
}

#[test]
fn legacy_or_unusable_index_keeps_the_matching_note_instead_of_rereading_the_parent() {
    for case in [
        "legacy",
        "corrupt",
        "wrong-id",
        "symlink",
        "truncated",
        "short-offset",
    ] {
        let l = Lab::new();
        l.shared();
        let log = l.log(1, SID1, "Original", &l.web);
        let prompt = continue_from(&l, SID1, "2");
        store_child(&l, &prompt);
        let note = l.notes().pop().unwrap();
        let index = note.with_file_name("sources-v1.json");
        let mut saved: Value = serde_json::from_str(&read(&index)).unwrap();
        fs::write(&log, read(&log) + &records(&[user("NEW_BRANCH")])).unwrap();
        match case {
            "legacy" => fs::remove_file(index).unwrap(),
            "corrupt" => fs::write(index, "[").unwrap(),
            "wrong-id" => fs::write(&index, read(&index).replace(SID1, SID3)).unwrap(),
            "symlink" => {
                let other = l.home.join("untrusted");
                fs::rename(&index, &other).unwrap();
                symlink(other, &index).unwrap();
            }
            "truncated" => fs::write(log, records(&[meta(SID1, &l.web)])).unwrap(),
            "short-offset" => {
                saved[0]["end"] = json!(4);
                fs::write(&index, saved.to_string()).unwrap();
            }
            _ => unreachable!(),
        }
        continue_from(&l, SID2, "3");
        let next = read(child_note(&l));
        assert!(next.contains(note.to_str().unwrap()), "{case}");
        assert!(!next.contains("NEW_BRANCH"), "{case}");
        assert!(read(&note).contains("Sample request"));
    }
}

#[test]
fn a_rewritten_prefix_cannot_leave_a_different_image_in_the_child_snapshot() {
    let l = Lab::new();
    l.shared();
    let log = l.rollout(1, SID1);
    let body = |data: &str| {
        let mut msg = user("");
        msg["payload"]["item"]["content"] = json!([
            {"type":"image","url":format!("data:image/png;base64,{data}")},
            {"type":"text","text":"Saved image"}
        ]);
        records(&[meta(SID1, &l.web), msg, user("Follow-up")])
    };
    fs::write(&log, body("b25l")).unwrap();
    store_child(&l, &continue_from(&l, SID1, "2"));
    let note = l.notes().pop().unwrap();
    fs::write(&log, body("dHdv")).unwrap(); // same length, different bytes
    continue_from(&l, SID2, "3");
    let child = child_note(&l);
    assert!(read(&child).contains(note.to_str().unwrap()));
    assert_eq!(
        read(note.with_file_name(format!("image-{SID1}-1.png"))),
        "one"
    );
    assert!(!child.with_file_name(format!("image-{SID1}-1.png")).exists());
}

#[test]
fn third_handoff_uses_the_newest_copy_for_each_message_even_after_cleanup() {
    let l = Lab::new();
    l.shared();
    let clip = l.home.join("clip.gif");
    let missing = l.home.join("initially-unavailable.gif");
    let mut first = user("");
    first["payload"]["item"]["content"] = json!([
        {"type":"local_image","path":missing}, {"type":"local_image","path":clip},
        {"type":"text","text":"Original [Image #1] [Image #2]"}
    ]);
    fs::write(&clip, PIXEL).unwrap();
    let root = l.rollout(1, SID1);
    fs::write(&root, records(&[meta(SID1, &l.web), first])).unwrap();
    let one = continue_from(&l, SID1, "2");
    let first_note = l.notes().pop().unwrap();
    fs::write(&root, read(&root) + &records(&[user("Late edit A")])).unwrap();
    let mut replacement = PIXEL.to_vec();
    replacement[13] = 255;
    fs::write(&clip, &replacement).unwrap();
    fs::write(&missing, &replacement).unwrap();
    let mut second = user("");
    second["payload"]["item"]["content"] = json!([
        {"type":"local_image","path":clip}, {"type":"text","text":"Next [Image #1]"}
    ]);
    let child = l.rollout(2, SID2);
    fs::write(&child, records(&[meta(SID2, &l.web), user(&one), second])).unwrap();
    let two = continue_from(&l, SID2, "3");
    fs::remove_dir_all(first_note.parent().unwrap()).unwrap();
    fs::remove_file(&clip).unwrap();
    fs::write(&child, read(&child) + &records(&[user("Late edit B")])).unwrap();
    fs::write(
        l.rollout(3, SID3),
        records(&[meta(SID3, &l.web), user(&two), user("Latest")]),
    )
    .unwrap();
    continue_from(&l, SID3, "1");
    let note = l
        .notes()
        .into_iter()
        .find(|p| read(p).contains("Latest"))
        .unwrap();
    let body = read(&note);
    assert!(body.contains("Original [Image #1: вложение недоступно]"));
    assert!(body.contains("Next [Image #1:"));
    assert!(!body.contains("Late edit") && !body.contains("Продолжи сессию"));
    assert_eq!(body.matches("### Пользователь").count(), 3);
    assert!(!note.with_file_name(format!("image-{SID1}-1.gif")).exists());
    for (id, number, bytes) in [(SID1, 2, PIXEL), (SID2, 1, replacement.as_slice())] {
        let copy = note.with_file_name(format!("image-{id}-{number}.gif"));
        assert!(body.contains(copy.to_str().unwrap()));
        assert_eq!(fs::read(copy).unwrap(), bytes);
    }
    let index: Value = serde_json::from_str(&read(note.with_file_name("sources-v1.json"))).unwrap();
    for (i, id) in [SID3, SID2, SID1].iter().enumerate() {
        assert_eq!(index[i]["id"], *id);
    }
}

#[test]
fn missing_saved_bytes_cannot_be_replaced_by_a_live_path_or_symlink() {
    let l = Lab::new();
    l.shared();
    let clip = l.home.join("clip.gif");
    fs::write(&clip, PIXEL).unwrap();
    let mut input = user("");
    input["payload"]["item"]["content"] = json!([
        {"type":"local_image","path":clip}, {"type":"local_image","path":clip}
    ]);
    fs::write(l.rollout(1, SID1), records(&[meta(SID1, &l.web), input])).unwrap();
    store_child(&l, &continue_from(&l, SID1, "2"));
    let note = l.notes().pop().unwrap();
    for i in [1, 2] {
        let file = note.with_file_name(format!("image-{SID1}-{i}.gif"));
        fs::remove_file(&file).unwrap();
        if i == 2 {
            symlink(&clip, &file).unwrap();
        }
    }
    continue_from(&l, SID2, "3");
    let child = child_note(&l);
    assert_eq!(read(&child).matches("вложение недоступно").count(), 2);
    assert_eq!(fs::read_dir(child.parent().unwrap()).unwrap().count(), 2);
}
