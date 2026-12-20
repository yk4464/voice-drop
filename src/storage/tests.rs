use super::*;
use tempfile::tempdir;

fn sample(path: &Path) -> Result<()> {
    let mut data = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\0\0\0\0".to_vec();
    let bytes = 48_000u32;
    data[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
    data[40..44].copy_from_slice(&bytes.to_le_bytes());
    data.resize(44 + bytes as usize, 0);
    fs::write(path, data)?;
    Ok(())
}

#[test]
fn settings_roundtrip_and_legacy_json() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let default = Settings::load(root)?;
    assert_eq!(default.hotkey.key, 0x5d);
    assert_eq!(default.mode, TalkMode::Hold);
    assert!(!default.auto_send && !default.restricted);
    assert_eq!(default.keep_days, 7);
    let file = root.join("settings.json");
    fs::write(
        &file,
        r#"{"Hotkey":{"Key":5,"Modifiers":"Alt, Control"},"Mode":"Toggle","DeviceId":"{0.0.1}","Format":"Ogg","AutoSend":false,"Restricted":true,"AllowedApps":["Codex","a.exe"],"Folder":"D:\\声音","KeepDays":30}"#,
    )?;
    let mut settings = Settings::load(root)?;
    assert_eq!(
        settings.hotkey,
        Shortcut {
            key: 5,
            modifiers: 3
        }
    );
    assert_eq!(settings.format, AudioFormat::Ogg);
    assert_eq!(settings.folder, Path::new(r"D:\声音"));
    settings.allowed_apps = Settings::parse_apps("codex, A.exe，a.EXE、b.exe；");
    assert_eq!(settings.allowed_apps, ["Codex", "A.exe", "b.exe"]);
    settings.save(root)?;
    let json: serde_json::Value = load(&file)?;
    assert_eq!(json["Hotkey"]["Modifiers"], "Alt, Control");
    assert_eq!(json["DeviceId"], "{0.0.1}");
    assert_eq!(Settings::load(root)?, settings);
    for bad in [
        r"\\host\share",
        "D:relative",
        "abc",
        r"C:\abc:bad",
        r"C:\bad?path",
    ] {
        settings.folder = bad.into();
        assert!(settings.save(root).is_err());
    }
    assert_eq!(Settings::load(root)?.folder, Path::new(r"D:\声音"));
    Ok(())
}

#[test]
fn codex_delivery_preserves_legacy_choices_and_prefers_copy_on_conflict() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut settings = Settings::load(root)?;
    assert_eq!(settings.codex_mode(), CodexMode::Attach);
    for mode in [
        CodexMode::Local,
        CodexMode::Send,
        CodexMode::CopyOnly,
        CodexMode::Attach,
    ] {
        settings.set_codex_mode(mode);
        settings.save(root)?;
        assert_eq!(Settings::load(root)?.codex_mode(), mode);
        let json: serde_json::Value = load(&root.join("settings.json"))?;
        assert_eq!(json["AutoSend"], mode == CodexMode::Send);
    }
    let path = root.join("settings.json");
    save(&path, &serde_json::json!({"AutoSend":true, "Folder":root}))?;
    assert_eq!(Settings::load(root)?.codex_mode(), CodexMode::Send);
    save(
        &path,
        &serde_json::json!({"AutoSend":true, "CopyOnly":true, "Folder":root}),
    )?;
    assert_eq!(Settings::load(root)?.codex_mode(), CodexMode::CopyOnly);
    save(
        &path,
        &serde_json::json!({"AutoSend":true,"LocalOnly":true,"Folder":root}),
    )?;
    assert_eq!(Settings::load(root)?.codex_mode(), CodexMode::Local);
    Ok(())
}

#[test]
fn legacy_ledger_checks_windows_time_and_invalid_paths() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let id = "VoiceDrop-20261218-091201-012345cdef";
    let file = root.join(format!("{id}.wav"));
    sample(&file)?;
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
    fs::File::options()
        .write(true)
        .open(&file)?
        .set_modified(time)?;
    let ledger = root.join("recordings.json");
    let mut json = serde_json::json!([{"Id":id,"Directory":root,"Format":"Wav","CreatedUtc":"2026-12-18T09:12:01.1234567Z","Pending":false,"Size":48044,"ModifiedTicks":639355968000000000u64}]);
    save(&ledger, &json)?;
    let mut library = Library::load(root)?;
    let clip = library.items()[0].clone();
    assert!(clip.title.is_empty() && !clip.favorite);
    assert_eq!(library.prepare(clip.clone())?, clip);
    json[0]["Id"] = "../another-file".into();
    save(&ledger, &json)?;
    assert!(Library::load(root).is_err());
    assert!(file.is_file());
    Ok(())
}

#[test]
fn organization_survives_retry_restart_and_retention() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut library = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let mut clip = Clip::new(&settings);
    clip.created_utc -= TimeDelta::days(12);
    sample(&library.source(&clip))?;
    library.track(clip.clone())?;
    let title = "会议🎤".repeat(26) + "一二";
    library.set_title(&clip.id, &format!("  {title}　"))?;
    library.set_favorite(&clip.id, true)?;
    library.track(clip.clone())?;
    let ready = library.prepare(clip.clone())?;
    assert_eq!(ready.title, title);
    assert!(ready.favorite && ready.pending);
    assert_eq!(ready.file(), clip.file());
    assert_eq!(ready.label(), clip.label());
    library.complete(&ready)?;

    let mut library = Library::load(root)?;
    let item = &library.items()[0];
    assert_eq!(item.title, title);
    assert!(item.favorite && !item.pending);
    library.cleanup(7, Utc::now(), |_| panic!("收藏的录音不参与清理"))?;
    assert!(ready.file().is_file());
    library.set_title(&ready.id, "　 ")?;
    assert!(Library::load(root)?.items()[0].title.is_empty());
    library.set_favorite(&ready.id, false)?;
    let mut library = Library::load(root)?;
    library.cleanup(7, Utc::now(), |_| Ok(false))?;
    assert!(!ready.file().exists() && library.items().is_empty());
    Ok(())
}

#[test]
fn invalid_edits_and_failed_saves_leave_metadata_unchanged() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut library = Library::load(root)?;
    let clip = Clip::new(&Settings::load(root)?);
    sample(&library.source(&clip))?;
    library.track(clip.clone())?;
    library.set_title(&clip.id, "本地标题")?;
    let before = library.items().to_vec();
    for title in ["题".repeat(81).as_str(), "不\0行", "换\n行", "\t制表符"] {
        assert!(library.set_title(&clip.id, title).is_err());
    }
    assert!(library.set_title("不存在", "标题").is_err());
    assert!(library.set_favorite("不存在", true).is_err());

    let _lock = open_readonly(&root.join("recordings.json"))?;
    assert!(library.set_title(&clip.id, "无法保存").is_err());
    assert!(library.set_favorite(&clip.id, true).is_err());
    assert_eq!(library.items(), before);
    assert_eq!(Library::load(root)?.items(), before);
    Ok(())
}

#[test]
fn pending_opus_recover_and_retry() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut lib = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Ogg;
    let clip = Clip::new(&settings);
    sample(&lib.source(&clip))?;
    lib.track(clip.clone())?;
    let mut lib = Library::load(root)?;
    let ready = lib.prepare(lib.items()[0].clone())?;
    assert_eq!(ready.format, AudioFormat::Ogg);
    assert!(fs::read(ready.file())?.starts_with(b"OggS"));
    assert!(!lib.source(&ready).exists());
    assert_eq!(lib.prepare(ready.clone())?, ready);
    lib.complete(&ready)?;
    assert!(!Library::load(root)?.items()[0].pending);
    let abandoned = Clip::new(&settings);
    sample(&lib.source(&abandoned))?;
    let lib = Library::load(root)?;
    assert!(
        lib.items()
            .iter()
            .any(|c| c.id == abandoned.id && c.pending && c.format == AudioFormat::Wav)
    );
    Ok(())
}

#[test]
fn failed_encoding_or_same_folder_preserves_source() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut lib = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    settings.folder = root.join("Pending").join("..").join("Pending");
    let mut clip = Clip::new(&settings);
    let source = lib.source(&clip);
    sample(&source)?;
    assert!(lib.prepare(clip.clone()).is_err());
    assert!(source.is_file());
    clip.directory = root.join("Recordings");
    fs::write(&source, b"broken")?;
    assert!(lib.prepare(clip.clone()).is_err());
    assert!(!clip.file().exists() && source.is_file());
    Ok(())
}

#[test]
fn unverified_destination_never_replaces_pending_audio() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut lib = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let clip = Clip::new(&settings);
    let source = lib.source(&clip);
    sample(&source)?;
    let original = fs::read(&source)?;
    lib.track(clip.clone())?;
    let clip = lib.items()[0].clone();
    fs::create_dir_all(&clip.directory)?;
    let mut other = original.clone();
    other[44] = 1;
    fs::write(clip.file(), &other)?;

    let mut lib = Library::load(root)?;
    assert!(lib.prepare(clip.clone()).is_err());
    assert_eq!(fs::read(&source)?, original);
    assert_eq!(fs::read(clip.file())?, other);
    assert_eq!(lib.available_path(&clip).as_ref(), Some(&source));
    assert_eq!(Library::load(root)?.items(), std::slice::from_ref(&clip));

    fs::rename(clip.file(), root.join("同名文件.wav"))?;
    let ready = lib.prepare(clip)?;
    assert_eq!(fs::read(ready.file())?, original);
    assert!(!source.exists());
    Ok(())
}

#[test]
fn retries_preserve_creation_order_and_skip_unreadable_recordings() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut lib = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let now = Utc::now();
    let mut clips = Vec::new();
    for age in [3, 0, 0] {
        let mut clip = Clip::new(&settings);
        clip.created_utc = now - TimeDelta::seconds(age);
        sample(&lib.source(&clip))?;
        lib.track(clip.clone())?;
        clips.push(clip);
    }
    let first = lib.prepare(clips[1].clone())?;
    let second = lib.prepare(clips[2].clone())?;
    let old = lib.prepare(clips[0].clone())?;
    lib.prepare(old.clone())?;
    assert_eq!(lib.items(), &[first.clone(), second.clone(), old]);
    let lib = Library::load(root)?;
    assert_eq!(lib.latest(), Some(&first));

    let lock = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(first.file())?;
    let lib = Library::load(root)?;
    assert!(lib.preview_path(&first).is_err());
    assert_eq!(lib.latest(), Some(&second));
    drop(lock);
    assert_eq!(lib.latest(), Some(&first));
    Ok(())
}

#[test]
fn an_unverified_file_is_never_adopted_when_the_source_disappears() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut lib = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let mut clip = Clip::new(&settings);
    clip.created_utc -= TimeDelta::days(8);
    let source = lib.source(&clip);
    sample(&source)?;
    lib.track(clip.clone())?;
    fs::create_dir_all(&clip.directory)?;
    fs::rename(source, root.join("移走的原件.wav"))?;
    sample(&clip.file())?;
    let original = fs::read(clip.file())?;

    let mut lib = Library::load(root)?;
    let clip = lib.items()[0].clone();
    assert!(lib.latest().is_none());
    assert!(lib.preview_path(&clip).is_err());
    assert!(lib.prepare(clip.clone()).is_err());
    lib.cleanup(7, Utc::now(), |_| panic!("不能清理未经核实的文件"))?;
    assert_eq!(fs::read(clip.file())?, original);
    assert_eq!(Library::load(root)?.items(), &[clip]);
    Ok(())
}

#[test]
fn modified_sources_and_outputs_are_not_used_after_restart() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut lib = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let pending = Clip::new(&settings);
    sample(&lib.source(&pending))?;
    lib.track(pending.clone())?;
    let ready = Clip::new(&settings);
    sample(&lib.source(&ready))?;
    let ready = lib.prepare(ready)?;
    lib.complete(&ready)?;
    for path in [lib.source(&pending), ready.file()] {
        let file = fs::File::options().write(true).open(path)?;
        file.set_modified(std::time::UNIX_EPOCH)?;
    }

    let mut lib = Library::load(root)?;
    assert_eq!(lib.items().len(), 2);
    assert!(lib.latest().is_none());
    for clip in lib.items().to_vec() {
        assert!(lib.preview_path(&clip).is_err());
        assert!(lib.prepare(clip).is_err());
    }
    assert!(lib.source(&pending).is_file() && !pending.file().exists() && ready.file().is_file());
    Ok(())
}

#[test]
fn offline_directory_survives_cleanup_and_new_recordings() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut lib = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let now = Utc::now();
    let mut clip = Clip::new(&settings);
    clip.created_utc = now - TimeDelta::days(8);
    sample(&lib.source(&clip))?;
    let ready = lib.prepare(clip)?;
    lib.complete(&ready)?;
    let offline = root.join("暂时离线");
    fs::rename(&ready.directory, &offline)?;

    let mut lib = Library::load(root)?;
    assert!(lib.latest().is_none());
    lib.cleanup(7, now, |_| panic!("离线目录不应访问剪贴板"))?;
    settings.folder = root.join("其他录音");
    let other = Clip::new(&settings);
    sample(&lib.source(&other))?;
    let other = lib.prepare(other)?;
    let lib = Library::load(root)?;
    assert_eq!(lib.items().len(), 2);
    assert_eq!(lib.latest(), Some(&other));
    fs::rename(offline, &ready.directory)?;
    assert_eq!(lib.preview_path(&lib.items()[1])?, ready.file());
    assert_eq!(Library::load(root)?.items().len(), 2);

    // 目录可用时，确实已移走的录音不再占用历史列表。
    fs::rename(ready.file(), root.join("移走的成品.wav"))?;
    assert_eq!(Library::load(root)?.items(), &[other]);
    Ok(())
}

#[test]
fn a_preserved_source_can_restore_a_missing_pending_output() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut lib = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let clip = Clip::new(&settings);
    let source = lib.source(&clip);
    sample(&source)?;
    let preserved = root.join("原始录音.wav");
    fs::hard_link(&source, &preserved)?;
    let ready = lib.prepare(clip)?;
    fs::rename(&preserved, &source)?;
    fs::rename(ready.file(), root.join("移走的成品.wav"))?;

    let mut lib = Library::load(root)?;
    let clip = lib.latest().unwrap().clone();
    assert_eq!(lib.preview_path(&clip)?, source);
    let original = fs::read(&source)?;
    let restored = lib.prepare(clip)?;
    assert_eq!(fs::read(lib.preview_path(&restored)?)?, original);
    assert!(!source.exists());
    Ok(())
}

#[test]
fn export_preserves_pending_audio_and_never_claims_a_copy() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut library = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::M4a;
    let clip = Clip::new(&settings);
    let source = library.source(&clip);
    sample(&source)?;
    let mut audio = fs::read(&source)?;
    audio.extend([12, 34, 56, 78]);
    fs::write(&source, &audio)?;
    library.track(clip.clone())?;
    let ledger = fs::read(root.join("recordings.json"))?;
    // 默认编码目录不可用，仍然可以单独取出带完整尾音的 WAV。
    fs::write(&settings.folder, b"occupied")?;
    assert!(library.prepare(clip.clone()).is_err());
    let copy = root.join("我的副本.wav");
    library.save_copy(&clip, &copy)?;
    let saved = fs::read(&copy)?;
    assert_eq!(&saved[44..], &audio[44..]);
    assert_eq!(u32::from_le_bytes(saved[40..44].try_into()?), 48004);
    assert_eq!(fs::read(&source)?, audio);
    assert_eq!(fs::read(root.join("recordings.json"))?, ledger);
    assert!(library.save_copy(&clip, &copy).is_err());
    assert!(
        library
            .save_copy(&clip, &copy.with_extension("mp3"))
            .is_err()
    );
    assert!(
        library
            .save_copy(&clip, &root.join("Pending").join("副本.wav"))
            .is_err()
    );
    assert_eq!(fs::read(&copy)?, saved);
    assert_eq!(fs::read(&settings.folder)?, b"occupied");
    Ok(())
}

#[test]
fn range_export_holds_the_source_and_keeps_the_pending_entry() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut library = Library::load(root)?;
    let clip = Clip::new(&Settings::load(root)?);
    let source = library.source(&clip);
    sample(&source)?;
    let mut audio = fs::read(&source)?;
    audio[44 + 12_000..44 + 36_000].fill(17);
    fs::write(&source, &audio)?;
    library.track(clip.clone())?;
    library.set_favorite(&clip.id, true)?;
    let ledger = fs::read(root.join("recordings.json"))?;

    let export = root.join("中间片段.WAV");
    library.export_range(&clip, &export, AudioFormat::Wav, 0.25..0.75, || {
        assert!(fs::File::options().write(true).open(&source).is_err());
        false
    })?;
    let saved = fs::read(&export)?;
    assert_eq!(&saved[44..], &audio[44 + 12_000..44 + 36_000]);
    assert!(
        library
            .export_range(&clip, &export, AudioFormat::Wav, 0.0..1.0, || false)
            .is_err()
    );
    assert_eq!(fs::read(&export)?, saved);
    fs::File::options().write(true).open(&source)?;
    assert_eq!(fs::read(&source)?, audio);
    assert_eq!(fs::read(root.join("recordings.json"))?, ledger);
    Ok(())
}

#[test]
fn copies_and_exports_cannot_occupy_staging_or_retry_paths() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut library = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    fs::create_dir_all(&settings.folder)?;
    settings.format = AudioFormat::Ogg;
    let clip = Clip::new(&settings);
    settings.format = AudioFormat::Wav;
    let other = Clip::new(&settings);
    for item in [&clip, &other] {
        sample(&library.source(item))?;
        library.track(item.clone())?;
    }
    let nested = root.join("Pending").join("子目录");
    fs::create_dir(&nested)?;
    for path in [
        other.file(),
        settings
            .folder
            .join(format!("{}.WAV", other.id.to_uppercase())),
        nested.join("不应导出.wav"),
        nested.join("..").join("不应导出.wav"),
        root.join("格式错误.mp3"),
    ] {
        assert!(library.save_copy(&clip, &path).is_err());
        assert!(
            library
                .export_range(&clip, &path, AudioFormat::Wav, 0.0..1.0, || false)
                .is_err()
        );
        assert!(missing(&path));
    }
    assert!(
        library
            .export_range(&clip, &clip.file(), AudioFormat::Ogg, 0.0..1.0, || false)
            .is_err()
    );
    assert!(missing(&clip.file()));
    let copy = root.join(format!("{}.wav", other.id));
    library.save_copy(&clip, &copy)?;
    assert!(copy.is_file());
    assert!(library.prepare(clip)?.file().is_file());
    assert!(library.prepare(other)?.file().is_file());
    Ok(())
}

#[test]
fn completed_audio_is_read_locked_during_preview_and_copied_verbatim() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut library = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Ogg;
    let clip = Clip::new(&settings);
    sample(&library.source(&clip))?;
    let ready = library.prepare(clip)?;
    library.complete(&ready)?;
    let loaded = &library.items()[0];
    let active = library.open_recording(loaded)?;
    assert!(!active.original);
    assert!(fs::File::options().write(true).open(&active.path).is_err());
    let destination = root.join("保留一份.ogg");
    library.save_copy(loaded, &destination)?;
    assert_eq!(fs::read(&destination)?, fs::read(&active.path)?);
    let later = Utc::now() + TimeDelta::days(10);
    library.cleanup(7, later, |_| Ok(false))?;
    assert!(ready.file().is_file() && library.items().len() == 1);
    drop(active);
    library.cleanup(7, later, |_| Ok(false))?;
    assert!(!ready.file().exists() && destination.is_file());
    Ok(())
}

#[test]
fn a_locked_source_can_be_retried_after_preview_releases_it() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut library = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let clip = Clip::new(&settings);
    sample(&library.source(&clip))?;
    library.track(clip.clone())?;
    let preview = library.open_recording(&clip)?;
    assert!(library.prepare(clip.clone()).is_err());
    assert!(clip.file().is_file() && preview.path.is_file());
    assert!(Library::load(root)?.items()[0].pending);
    drop(preview);
    let ready = library.prepare(clip)?;
    assert!(ready.file().is_file() && !library.source(&ready).exists());
    Ok(())
}

#[test]
fn cleanup_rechecks_the_file_after_reading_the_clipboard() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut library = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let clip = Clip::new(&settings);
    sample(&library.source(&clip))?;
    let ready = library.prepare(clip)?;
    library.complete(&ready)?;
    let moved = root.join("原录音.wav");
    library.cleanup(7, Utc::now() + TimeDelta::days(10), |path| {
        fs::rename(path, &moved)?;
        fs::write(path, b"another recording")?;
        Ok(false)
    })?;
    assert_eq!(fs::read(ready.file())?, b"another recording");
    assert!(moved.is_file());
    assert_eq!(library.items().len(), 1);
    assert!(library.preview_path(&ready).is_err());
    Ok(())
}

#[test]
fn cleanup_protects_pending_recent_edited_and_clipboard_files() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut lib = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let now = Utc::now();
    let mut clips = vec![];
    for days in [10, 8, 2, 9, 12] {
        let mut clip = Clip::new(&settings);
        clip.created_utc = now - TimeDelta::days(days);
        sample(&lib.source(&clip))?;
        let ready = lib.prepare(clip)?;
        if days != 8 {
            lib.complete(&ready)?;
        }
        clips.push(ready);
    }
    let external = settings.folder.join("外部录音.wav");
    sample(&external)?;
    fs::write(clips[3].file(), b"changed")?;
    assert!(lib.prepare(clips[3].clone()).is_err());
    lib.cleanup(0, now, |_| panic!("不应访问剪贴板"))?;
    assert!(clips[0].file().exists());
    lib.cleanup(7, now, |path| Ok(path == clips[4].file()))?;
    assert!(!clips[0].file().exists());
    assert!(external.is_file() && clips[1..].iter().all(|c| c.file().is_file()));
    assert_eq!(Library::load(root)?.items().len(), 4);
    Ok(())
}
