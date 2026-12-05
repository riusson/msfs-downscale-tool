use super::*;
use crate::{synthetic_ktx2::texture, synthetic_package::Fixture};
use std::fs;

#[test]
fn newly_marked_state_preserves_displaced_file_until_recovery_retry() {
    let f = Fixture::new();
    let original = texture(133, 4096, 8, 2, &[]);
    let s = Selection {
        source: f.package("aircraft", &[("panel.ktx2", &original)]),
        output: f.0.join("backup"),
        cap: 2048,
    };
    let state = f.0.join("state");
    let id = preview(&s, || false).unwrap().id;
    let intent = state.join(format!("{id}.json.swap"));
    let ready = || {
        fs::read(&intent)
            .is_ok_and(|bytes| !serde_json::from_slice::<Pending>(&bytes).unwrap().preparing)
    };
    let error =
        apply_with_state(&s, &id, ready, |_, _| {}, &state, platform::available).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    let record = fs::read(&intent).unwrap();
    let pending: Pending = serde_json::from_slice(&record).unwrap();
    let target = s.source.join(&pending.installed_path);
    let scratch = target.parent().unwrap().join(&pending.scratch);
    let replacement = fs::read(scratch.join(NEW)).unwrap();
    // ReplaceFileW moved the original aside but never installed the new file.
    fs::rename(&target, scratch.join(OLD)).unwrap();

    let marker = state.join("BACKUP-COMPLETE");
    let error = with_recovery_state(&s.source, &state, |roots, _, dir, active| {
        let (name, transaction) = active.unwrap();
        let journal = Journal {
            state: dir,
            state_path: &state,
            name: format!("{name}.swap"),
        };
        journal.recover(roots, &transaction, &|| fs::write(&marker, b"preserve"))
    })
    .unwrap_err();
    assert!(error.to_string().contains("retained backup"), "{error}");
    assert!(!target.try_exists().unwrap());
    assert_eq!(fs::read(&marker).unwrap(), b"preserve");
    assert_eq!(fs::read(&intent).unwrap(), record);
    assert_eq!(fs::read(scratch.join(OLD)).unwrap(), original);
    assert_eq!(fs::read(scratch.join(NEW)).unwrap(), replacement);

    fs::remove_file(marker).unwrap();
    restore_with_state(&s.source, || false, &state).unwrap();
    assert_eq!(fs::read(target).unwrap(), original);
    assert!(!scratch.exists() && !intent.exists());
}
