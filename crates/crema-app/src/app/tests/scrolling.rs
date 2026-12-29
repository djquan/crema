use super::*;
use crema_library::ThumbCache;

fn request(h: &Harness, id: AssetId) -> &ThumbRequest {
    h.thumbs
        .iter()
        .rev()
        .find_map(|e| {
            let Effect::Thumbs { requests, .. } = e else {
                return None;
            };
            requests.iter().find(|r| r.id == id)
        })
        .expect("a thumbnail request")
}

fn decode(cache: &ThumbCache, job: &ThumbRequest) -> Message {
    let tile = cache.thumbnail(&job.asset, &job.edits);
    Message::Thumb {
        id: job.id,
        ticket: job.ticket,
        result: Ok(disk::thumb_image(tile).unwrap()),
    }
}

fn add_photo(h: &mut Harness, name: &str) {
    let photo = h.path(name);
    fs::copy(h.path("middle.jpg"), &photo).unwrap();
    for batch in crema_library::scan_photos(&BTreeSet::from([photo])) {
        let (arrivals, warnings) = disk::arrivals(batch);
        assert!(warnings.is_empty());
        h.send(Message::Scanned {
            generation: h.app.scan.generation,
            arrivals,
            warnings,
        });
    }
}

#[test]
fn a_scan_that_adds_photos_below_the_view_accepts_the_first_thumbnail() {
    let mut h = Harness::generated(&["middle.jpg"]);
    let dir = TempDir::new("grid-cache");
    let id = h.id("middle.jpg");
    let reply = decode(&ThumbCache::new(dir.path().to_owned()), request(&h, id));
    h.thumbs.clear();
    add_photo(&mut h, "z.jpg");
    assert_eq!(h.names(), ["middle.jpg", "z.jpg"]);
    h.send(reply);
    assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Ready(_))));
    assert!(h.thumbs.iter().all(
        |e| matches!(e, Effect::Thumbs {requests, ..} if requests.iter().all(|r| r.id != id))
    ));
}

#[test]
fn a_scan_that_moves_a_waiting_photo_requeues_it_at_the_new_position() {
    let mut h = Harness::generated(&["middle.jpg"]);
    let dir = TempDir::new("moved-tile");
    let cache = ThumbCache::new(dir.path().to_owned());
    let id = h.id("middle.jpg");
    let old = decode(&cache, request(&h, id));
    add_photo(&mut h, "a.jpg");
    let new = request(&h, id);
    assert_eq!(new.index, 1);
    let reply = decode(&cache, new);
    h.send(old);
    assert!(h.app.thumbs.picture(&id).is_none());
    h.send(reply);
    assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Ready(_))));
}

#[test]
fn a_rescan_picks_up_new_edits_even_when_the_photo_stays_in_place() {
    for ready in [true, false] {
        let mut h = Harness::generated(&["middle.jpg"]);
        let dir = TempDir::new("changed-tile");
        let cache = ThumbCache::new(dir.path().to_owned());
        let id = h.id("middle.jpg");
        let old = decode(&cache, request(&h, id));
        if ready {
            h.send(old.clone());
        }
        let mut edits = EditParams::default();
        edits.tone.enabled = true;
        edits.tone.params.exposure_ev = 1.5;
        xmp::write(
            h.app.library.asset(id).unwrap(),
            &SidecarChange {
                edits: Some(edits.clone()),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        h.rescan();
        assert_eq!(h.meta("middle.jpg").edits, edits);
        let new = request(&h, id);
        assert_eq!(new.edits.tone.params.exposure_ev, 1.5);
        let reply = decode(&cache, new);
        h.send(old);
        assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Pending { .. })));
        h.send(reply);
        let image = h.app.thumbs.picture(&id).unwrap();
        let Handle::Rgba { pixels, .. } = &image.handle else {
            panic!("a decoded tile")
        };
        assert!(pixels[0] > 100, "the edit makes the tile brighter");
    }
}

/// Only the update and request path is timed. Generate and decode the tiles first.
#[test]
#[ignore = "release measurement of scrolling a populated grid"]
fn scrolling_back_and_forth_keeps_the_warm_grid_ready() {
    use std::time::Instant;

    let names: Vec<_> = (0..5000).map(|i| format!("{i:05}.jpg")).collect();
    let mut h = Harness::generated(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let cache_dir = TempDir::new("scroll-cache");
    let cache = ThumbCache::new(cache_dir.path().to_owned());
    let viewport = h.app.grid_size;
    let layout = h.app.layout();
    assert_eq!(h.app.library.shown().len(), 5000);
    let mut decoded = 0;
    for row in 0..=125 {
        h.send(Message::Scrolled {
            offset_y: layout.row_top(row),
            viewport,
        });
        for effect in std::mem::take(&mut h.thumbs) {
            let Effect::Thumbs { requests, .. } = effect else {
                unreachable!()
            };
            for request in requests {
                let tile = cache.thumbnail(&request.asset, &request.edits);
                let image = disk::thumb_image(tile).unwrap();
                h.send(Message::Thumb {
                    id: request.id,
                    ticket: request.ticket,
                    result: Ok(image),
                });
                decoded += 1;
            }
        }
        assert!(h.app.visible_thumbs_settled());
    }
    assert!(decoded > 600);
    for px in [8, 80] {
        let end = layout.row_top(120) as usize;
        let mut offsets = (0..end).step_by(px).map(|y| y as f32).collect::<Vec<_>>();
        offsets.extend_from_within(..);
        let middle = offsets.len() / 2;
        offsets[middle..].reverse();
        let mut changed = 0;
        let mut prior = h.app.grid_range();
        let start = Instant::now();
        let messages = 50000;
        for offset_y in offsets.iter().copied().cycle().take(messages) {
            let effects = h.app.update(Message::Scrolled { offset_y, viewport });
            let visible = h.app.grid_range();
            assert_eq!(h.app.scroll_y, offset_y);
            assert!(h.app.visible_thumbs_settled());
            let mut reprioritized = false;
            for effect in effects {
                if let Effect::Thumbs {
                    requests,
                    visible: priority,
                } = effect
                {
                    assert!(requests.is_empty());
                    assert_eq!(priority, visible);
                    reprioritized = true;
                }
            }
            assert_eq!(reprioritized, visible != prior);
            changed += usize::from(reprioritized);
            prior = visible;
        }
        let elapsed = start.elapsed();
        assert!(changed > 1000);
        eprintln!(
            "scroll step={px} tiles={decoded} moves={messages} priority={changed} us={}",
            elapsed.as_micros()
        );
    }
}

#[test]
#[ignore = "release measurement of filtering a populated grid"]
fn searching_a_large_grid_keeps_results_in_order() {
    use std::time::Instant;

    let names: Vec<_> = (0..10_000).map(|i| format!("IMG_{i:04}.jpg")).collect();
    let mut h = Harness::generated(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let all = h.app.library.shown().to_vec();
    assert_eq!(all.len(), names.len());
    let steps = [
        ("i", 0..10_000),
        ("IMg_", 0..10_000),
        ("img_4", 4000..5000),
        ("IMG_42", 4200..4300),
        ("IMG_420", 4200..4210),
        ("IMG_4209", 4209..4210),
        ("missing", 0..0),
        ("", 0..10_000),
    ];
    let mut times = Vec::new();
    for (text, range) in steps.iter().cycle().take(240) {
        let message = Message::Search((*text).to_owned());
        let start = Instant::now();
        let effects = h.app.update(message);
        times.push(start.elapsed().as_micros());
        assert_eq!(h.app.library.shown(), &all[range.clone()]);
        drop(effects);
    }
    times.sort_unstable();
    eprintln!(
        "10,000 photos, {} searches, median {} us, p95 {} us",
        times.len(),
        times[times.len() / 2],
        times[times.len() * 95 / 100],
    );
}

#[test]
fn leaving_a_warm_grid_and_returning_requeues_only_the_unfinished_rows() {
    let names: Vec<_> = (0..240).map(|i| format!("{i:03}.jpg")).collect();
    let mut h = Harness::generated(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let dir = TempDir::new("warm-return");
    let cache = ThumbCache::new(dir.path().to_owned());
    for effect in std::mem::take(&mut h.thumbs) {
        let Effect::Thumbs { requests, .. } = effect else {
            unreachable!()
        };
        for job in requests {
            h.send(decode(&cache, &job));
        }
    }
    assert!(h.app.visible_thumbs_settled());
    assert!(h.app.refresh_thumbs().is_empty());
    let viewport = h.app.grid_size;
    let away = Message::Scrolled {
        offset_y: h.app.layout().row_top(30),
        viewport,
    };
    h.send(away.clone());
    let id = h.app.library.shown()[h.app.grid_range().start];
    let ticket = request(&h, id).ticket;
    let late = decode(&cache, request(&h, id));
    h.thumbs.clear();
    h.send(Message::Scrolled {
        offset_y: 0.0,
        viewport,
    });
    assert!(h.app.visible_thumbs_settled());
    assert!(
        h.thumbs
            .iter()
            .all(|effect| matches!(effect,Effect::Thumbs{requests,..} if requests.is_empty()))
    );
    h.send(away);
    let replacement = request(&h, id);
    assert_ne!(replacement.ticket, ticket);
    let current = decode(&cache, replacement);
    h.send(late);
    assert!(h.app.thumbs.picture(&id).is_none());
    h.send(current);
    assert!(h.app.thumbs.picture(&id).is_some());
}
