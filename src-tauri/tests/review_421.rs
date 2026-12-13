//! MangaShelf 4.2.1 regression checks. All files are synthesized under TempDir.
use manga_library_lib as ms;
use ms::{
    db::{LibraryDatabase, UnifiedDbPool},
    domain::{Comic, FitMode, ReadMode, ReadingDirection},
    library::*,
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};
// Evict the global writer before TempDir cleanup on Windows.
struct PoolGuard(PathBuf);
impl Drop for PoolGuard {
    fn drop(&mut self) {
        UnifiedDbPool::evict_path(&self.0);
    }
}
fn setup(root: &Path, name: &str) -> PathBuf {
    let ch = root.join(name).join("01");
    fs::create_dir_all(&ch).unwrap();
    for i in 1..=3 {
        fs::write(ch.join(format!("{i}.jpg")), b"page").unwrap();
    }
    ch
}

#[test]
fn stale_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shelf");
    let db = tmp.path().join("db.sqlite");
    let _guard = PoolGuard(db.clone());
    let a = setup(&root, "A");
    setup(&root, "B");
    let first = scan_library(&root, Some(&db)).unwrap();
    let id = &first.comics.iter().find(|c| c.name == "A").unwrap().id;
    let cid = &format!("{id}::01");
    fs::write(a.join("4.jpg"), b"page").unwrap();
    let mut seen = false;
    let r = scan_library_with_progress(&root, Some(&db), &[] as &[&Path], |p| {
        if p.current_title == "B" {
            seen = true;
            let saved = save_read_progress(&db, id, cid, 2).unwrap().unwrap();
            let fav = set_comic_favorite(&db, id, true).unwrap().unwrap();
            set_reader_prefs(
                &db,
                id,
                ReadingDirection::Rtl,
                FitMode::Width,
                ReadMode::Scroll,
            )
            .unwrap();
            update_comic_metadata(
                &db,
                id,
                Some("编辑后的标题".into()),
                None,
                Some(vec!["新标签".into()]),
            )
            .unwrap();
            println!(
                "before batch saved={} favorite={}",
                saved.read_progress_page, fav.favorited
            );
            assert_eq!(saved.read_progress_page, 2);
            assert!(fav.favorited);
        }
        true
    })
    .unwrap();
    let after = r.comics.iter().find(|c| &c.id == id).unwrap();
    let chapter = UnifiedDbPool::for_db_path(&db)
        .with_reader(|d| d.list_chapters_for_comic(id))
        .unwrap();
    println!(
        "seen={seen}, updated={}, failed={}, pages={}, comic={}, chapter={}, favorite={}",
        r.updated,
        r.failed,
        after.image_count,
        after.read_progress_page,
        chapter[0].read_progress_page,
        after.favorited
    );
    assert!(seen);
    assert_eq!(after.name, "编辑后的标题");
    assert_eq!(after.tags, vec!["新标签"]);
    assert_eq!(after.reading_direction, ReadingDirection::Rtl);
    assert_eq!(after.fit_mode, FitMode::Width);
    assert_eq!(after.read_mode, ReadMode::Scroll);
    assert_eq!(
        (
            after.image_count,
            after.read_progress_page,
            chapter[0].read_progress_page,
            after.favorited
        ),
        (4, 2, 2, true)
    );
}

#[test]
fn deleted_during_scan_is_not_reinserted() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shelf");
    let db = tmp.path().join("db.sqlite");
    let _guard = PoolGuard(db.clone());
    let a = setup(&root, "A");
    setup(&root, "B");
    let first = scan_library(&root, Some(&db)).unwrap();
    let id = &first.comics.iter().find(|c| c.name == "A").unwrap().id;
    fs::write(a.join("4.jpg"), b"page").unwrap();
    let after = scan_library_with_progress(&root, Some(&db), &[] as &[&Path], |p| {
        if p.current_title == "B" {
            delete_library_comic(&db, id).unwrap();
        }
        true
    })
    .unwrap();
    assert!(after.comics.iter().all(|book| &book.id != id));
}

#[test]
fn progress_checks_chapter_ownership_and_page_bounds_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shelf");
    let db = tmp.path().join("db.sqlite");
    let _guard = PoolGuard(db.clone());
    setup(&root, "A");
    setup(&root, "B");
    let before = scan_library(&root, Some(&db)).unwrap();
    let a = &before.comics[0].id;
    let b = &before.comics[1].id;
    assert!(save_read_progress(&db, a, &format!("{b}::01"), 1).is_err());
    assert!(save_read_progress(&db, a, &format!("{a}::01"), 3).is_err());
    assert!(save_read_progress(&db, a, &format!("{a}::missing"), 1).is_err());
    let after = UnifiedDbPool::for_db_path(&db)
        .with_reader(|db| db.list_comics())
        .unwrap();
    assert_eq!(before.comics, after);
}

#[test]
fn missing_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("main");
    let extra = tmp.path().join("extra");
    let db = tmp.path().join("db.sqlite");
    let _guard = PoolGuard(db.clone());
    setup(&root, "A");
    setup(&extra, "B");
    let first = scan_library_with_progress(&root, Some(&db), &[&extra], |_| true).unwrap();
    let id = &first.comics.iter().find(|c| c.name == "B").unwrap().id;
    let pool = UnifiedDbPool::for_db_path(&db);
    let b = pool
        .with_writer(|d| d.toggle_bookmark(id, &format!("{id}::01"), "01", 1, None))
        .unwrap();
    let off = tmp.path().join("away");
    fs::rename(&extra, &off).unwrap();
    let delta = sync_targeted_library_delta(
        &root,
        Some(&db),
        &[&extra],
        None::<&Path>,
        &[extra.join("B").to_string_lossy().to_string()],
        |_| true,
    )
    .unwrap();
    assert_eq!(delta.missing, 0);
    let res = scan_library_with_progress(&root, Some(&db), &[&extra], |_| true);
    assert_eq!(res.as_ref().unwrap().failed, 1);
    let n = delete_missing_comics(&db).unwrap();
    let marks = pool.with_reader(|d| d.list_bookmarks(id)).unwrap();
    fs::rename(&off, &extra).unwrap();
    let back = scan_library_with_progress(&root, Some(&db), &[&extra], |_| true).unwrap();
    println!(
        "missing={:?} cleaned={} bookmarks {}->{} after reconnect added={}",
        res.map(|s| s.missing),
        n,
        b.len(),
        marks.len(),
        back.added
    );
    assert_eq!((n, b.len(), marks.len(), back.added), (0, 1, 1, 0));
}

#[test]
fn loose_jpg_slim() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shelf");
    let db = tmp.path().join("db.sqlite");
    let _guard = PoolGuard(db.clone());
    let ch = root.join("book").join("01");
    fs::create_dir_all(&ch).unwrap();
    image::RgbImage::new(128, 128)
        .save(ch.join("001.jpg"))
        .unwrap();
    fs::write(ch.join("notes.txt"), b"original").unwrap();
    scan_library(&root, Some(&db)).unwrap();
    // Exercises the explicit permanent-retirement branch using ONLY this TempDir.
    let r = slim_comics_to_webp_cbz_with_options(
        &root,
        None,
        Some(&db),
        &[] as &[&Path],
        None::<&Path>,
        true,
        |_| {},
    )
    .unwrap();
    println!(
        "converted={} skipped={} bytes={}->{} saved={} loose={}",
        r.converted_chapters,
        r.skipped_chapters,
        r.bytes_before,
        r.bytes_after,
        r.saved_bytes,
        ch.exists()
    );
    assert!(ch.join("notes.txt").is_file() && ch.join("001.jpg").is_file());
    assert_eq!(r.converted_chapters, 0);
}

#[test]
fn duplicate_import() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = tmp.path().join("backup.json");
    let db = |tag: &str| {
        let d = LibraryDatabase::open(tmp.path().join(format!("{tag}.sqlite"))).unwrap();
        d.migrate().unwrap();
        for vol in ["A", "B"] {
            let mut c =
                Comic::from_local_directory("Title", tmp.path().join(tag).join(vol).join("Title"));
            if tag == "old" {
                c.author = Some(vol.to_owned());
                c.favorited = true;
            }
            d.upsert_comic(&c).unwrap();
        }
        d
    };
    let src = db("old");
    src.export_library_backup(&backup).unwrap();
    let dst = db("new");
    let report = dst.import_library_backup(&backup);
    assert!(report.is_err());
    println!(
        "restored={:?} authors={:?} favorites={}",
        report.map(|r| r.restored_comics),
        dst.list_comics()
            .unwrap()
            .iter()
            .map(|c| c.author.clone())
            .collect::<Vec<_>>(),
        dst.list_comics()
            .unwrap()
            .iter()
            .filter(|c| c.favorited)
            .count()
    );
    // There is no unique stable key for either copy. Stop before updating user data.
    assert!(dst
        .list_comics()
        .unwrap()
        .iter()
        .all(|c| !c.favorited && c.author.is_none()));
    let one = dst.list_comics().unwrap().pop().unwrap();
    dst.delete_comic(&one.id).unwrap();
    let err = dst.import_library_backup(&backup).unwrap_err();
    assert!(err.to_string().contains("同时匹配"));
    assert!(!dst.list_comics().unwrap()[0].favorited);
}

#[test]
fn delta_perf() {
    for n in [100usize, 1000, 10000] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("shelf");
        let db = tmp.path().join("db.sqlite");
        let _guard = PoolGuard(db.clone());
        setup(&root, "A");
        scan_library(&root, Some(&db)).unwrap();
        let pool = UnifiedDbPool::for_db_path(&db);
        let fill: Vec<_> = (1..n)
            .map(|i| Comic::from_local_directory(format!("book{i}"), root.join(format!("book{i}"))))
            .collect();
        pool.with_writer(|d| d.upsert_comics(&fill)).unwrap();
        let mut ms = Vec::new();
        for i in 0..6 {
            let t = Instant::now();
            let d = sync_targeted_library_delta(
                &root,
                Some(&db),
                &[] as &[&Path],
                None::<&Path>,
                &[root.join("A").to_string_lossy().to_string()],
                |_| true,
            )
            .unwrap();
            assert_eq!(d.scanned, 1);
            assert!(d.upserted.is_empty());
            if i > 0 {
                ms.push(t.elapsed().as_millis());
            }
        }
        ms.sort();
        println!("n={n} ms={ms:?}");
    }
}

#[test]
fn dedup_rollback() {
    run_dedup(true);
}

#[test]
fn dedup_annotations() {
    run_dedup(false);
}
fn run_dedup(fail: bool) {
    use ms::mangacon::dedup_bind::*;
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _worker = LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shelf");
    let db = root.join("manga-library.sqlite");
    let _guard = PoolGuard(db.clone());
    for (book, ch) in [("A", "第01话"), ("B", "第01话"), ("B", "第02话")] {
        let p = root.join(book).join(ch);
        fs::create_dir_all(&p).unwrap();
        for i in 1..=3 {
            fs::write(p.join(format!("{i}.jpg")), b"image").unwrap();
        }
    }
    let first = scan_library(&root, Some(&db)).unwrap();
    let id = |name: &str| {
        first
            .comics
            .iter()
            .find(|c| c.name == name)
            .unwrap()
            .id
            .clone()
    };
    let a = id("A");
    let b = id("B");
    let ch = format!("{b}::第02话");
    let pool = UnifiedDbPool::for_db_path(&db);
    pool.with_writer(|d| {
        d.save_read_progress(&b, &ch, 2)?;
        d.toggle_bookmark(&b, &ch, "第02话", 2, None)?;
        let col = d.create_collection("to read")?;
        d.update_collection_comics(&col.id, std::slice::from_ref(&b), true)?;
        if fail {
            d.with_immediate_transaction(|tx| {
                tx.execute_batch(
                    "CREATE TRIGGER fail_dedup BEFORE DELETE ON comics
                     BEGIN SELECT RAISE(ABORT, 'simulated'); END;",
                )?;
                Ok(())
            })?;
        }
        Ok(())
    })
    .unwrap();
    let r = execute_deduplicate_comics(
        &db,
        &db,
        &root,
        ExecuteDeduplicateRequest {
            plans: vec![DeduplicateGroupPlan {
                group_id: "0".into(),
                winner_comic_id: a.clone(),
                loser_comic_ids: vec![b.clone()],
                preferred_remote_uri: None,
            }],
            move_loser_folders_to_trash: true,
            merge_missing_chapters: true,
        },
    );
    println!(
        "fail={fail} result={:?} chapter02 in A={} in B={} rows={}",
        r.as_ref().map(|rr| rr.rescued_chapters),
        root.join("A/第02话").is_dir(),
        root.join("B/第02话").is_dir(),
        pool.with_reader(|d| d.list_comics()).unwrap().len()
    );
    if fail {
        assert!(r.is_err());
        assert_eq!(pool.with_reader(|d| d.list_comics()).unwrap().len(), 2);
        assert!(root.join("B/第02话/1.jpg").is_file());
        assert!(!root.join("A/第02话").exists());
        return;
    }
    let res = r.unwrap();
    let s = sync_targeted_library_with_progress(
        &root,
        Some(&db),
        &[] as &[&Path],
        None::<&Path>,
        &res.affected_locations,
        |_| true,
    )
    .unwrap();
    let winner = s.comics.iter().find(|c| c.id == a).unwrap();
    println!(
        "resume={:?} ordinal={:?} bookmarks={} collections={} lastread={:?} chapters={:?}",
        winner.last_read_chapter_title,
        winner.last_read_chapter_ordinal,
        winner.bookmark_count,
        winner.collection_ids.len(),
        winner.last_read_at,
        pool.with_reader(|d| d.list_chapters_for_comic(&a))
            .unwrap()
            .iter()
            .map(|c| (&c.title, c.read_progress_page))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        (
            winner.bookmark_count,
            winner.collection_ids.len(),
            winner.last_read_chapter_title.as_deref()
        ),
        (1, 1, Some("第02话"))
    );
    assert!(winner.last_read_at.is_some());
    let chs = pool.with_reader(|d| d.list_chapters_for_comic(&a)).unwrap();
    assert_eq!(
        chs.iter()
            .find(|c| c.title == "第02话")
            .unwrap()
            .read_progress_page,
        2
    );
}

#[test]
fn cache_keeps_recovery_data() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shelf");
    let extra = tmp.path().join("extra");
    for base in [&root, &extra] {
        for sub in [".manga-library/dedup-trash", ".dedup_trash"] {
            let t = base.join(sub);
            fs::create_dir_all(t.join("original")).unwrap();
            fs::write(t.join("original/01.jpg"), b"page").unwrap();
            fs::write(t.join("manifest_test.jsonl"), b"{}").unwrap();
        }
    }
    clear_extract_cache(&root, &[&extra], Some(0)).unwrap();
    for base in [&root, &extra] {
        for sub in [".manga-library/dedup-trash", ".dedup_trash"] {
            let t = base.join(sub);
            assert!(t.join("original/01.jpg").exists() && t.join("manifest_test.jsonl").exists());
        }
    }
}

#[test]
fn backup_size() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("lib.sqlite");
    let d = LibraryDatabase::open(&p).unwrap();
    d.migrate().unwrap();
    d.with_immediate_transaction(|tx| {
        // SQL strings below are artificial identifiers, never read from disk.
        tx.execute_batch(
            "WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<10000)
             INSERT INTO comics(id,name,location,source_uri,chapter_count)
             SELECT 'local:e:/collection/illustrated-edition/volumes/book-'||i,
                    'book-'||i, 'book-'||i,
                    'local:e:/collection/illustrated-edition/volumes/book-'||i, 40
             FROM seq;
             WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<40)
             INSERT INTO chapters(id,comic_id,title,path,ordinal,page_count,read_progress_page)
             SELECT id||'::第'||i||'话', id,'第'||i||'话','test', i,24,23
             FROM comics CROSS JOIN seq;",
        )?;
        Ok(())
    })
    .unwrap();
    let backup = tmp.path().join("test.json");
    d.export_library_backup(&backup)
        .expect("large backup must export");
    println!("exported bytes={}", fs::metadata(&backup).unwrap().len());
    d.with_immediate_transaction(|tx| {
        tx.execute(
            "UPDATE chapters SET read_progress_page=0 WHERE comic_id=?1",
            ["local:e:/collection/illustrated-edition/volumes/book-10000"],
        )?;
        Ok(())
    })
    .unwrap();
    let restored = d
        .import_library_backup(&backup)
        .expect("successful export must be readable");
    assert_eq!(restored.restored_comics, 10000);
    assert_eq!(restored.skipped_chapter_records, 0);
    let last = d
        .list_chapters_for_comic("local:e:/collection/illustrated-edition/volumes/book-10000")
        .unwrap();
    assert_eq!(last.len(), 40);
    assert!(last.iter().all(|ch| ch.read_progress_page == 23));
}

#[test]
fn png16() {
    use std::io::{Read, Write};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shelf");
    let db = root.join("manga-library.sqlite");
    let _guard = PoolGuard(db.clone());
    let ch = root.join("A").join("01.cbz");
    fs::create_dir_all(ch.parent().unwrap()).unwrap();
    let img = image::ImageBuffer::<image::Rgb<u16>, Vec<u16>>::from_fn(512, 512, |x, y| {
        image::Rgb([(x % 512) as u16, ((x + y) % 256) as u16, 2001])
    });
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb16(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .unwrap();
    let mut z = zip::ZipWriter::new(fs::File::create(&ch).unwrap());
    z.start_file(
        "001.png",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    z.write_all(buf.get_ref()).unwrap();
    z.finish().unwrap();
    scan_library(&root, Some(&db)).unwrap();
    let r = slim_comics_to_webp_cbz(
        &root,
        None,
        Some(&db),
        &[] as &[&Path],
        None::<&Path>,
        |_| {},
    )
    .unwrap();
    let mut z = zip::ZipArchive::new(fs::File::open(&ch).unwrap()).unwrap();
    let mut out = vec![];
    z.by_index(0).unwrap().read_to_end(&mut out).unwrap();
    let decoded = image::load_from_memory(&out).unwrap();
    println!(
        "png16 converted={} bytes={}->{} decoded={:?},original=2001 output={}",
        r.converted_chapters,
        r.bytes_before,
        r.bytes_after,
        decoded.color(),
        decoded.to_rgb16().get_pixel(0, 0)[2]
    );
    assert_eq!(decoded.color(), image::ColorType::Rgb16);
    assert_eq!(decoded.to_rgb16().get_pixel(0, 0)[2], 2001);
}
