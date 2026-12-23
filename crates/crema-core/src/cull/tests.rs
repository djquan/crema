use std::time::Instant;

use super::*;

const CAMERA: u64 = 7;

/// A look that is the same for the same `scene` and unlike the look of any other.
fn look(scene: u64) -> Look {
    let mut state = scene.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut cells = [0u8; LOOK_LEN];
    for cell in &mut cells {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *cell = (state >> 32) as u8;
    }
    Look(cells)
}

fn frame(scene: u64, camera: u64, at_ms: Option<i64>) -> Measure {
    Measure {
        shot: at_ms.map(|at_ms| Shot { at_ms, camera }),
        size: (1600, 1067),
        look: look(scene),
        acuity: None,
    }
}

fn groups(frames: &[Measure]) -> Vec<Vec<usize>> {
    let refs: Vec<&Measure> = frames.iter().collect();
    bursts(&refs)
}

#[test]
fn frames_shot_close_together_of_one_scene_are_one_burst() {
    let frames: Vec<Measure> = (0..6).map(|i| frame(1, CAMERA, Some(i * 150))).collect();
    assert_eq!(groups(&frames), vec![vec![0, 1, 2, 3, 4, 5]]);
}

#[test]
fn two_bursts_back_to_back_stay_two() {
    let mut frames: Vec<Measure> = (0..4).map(|i| frame(1, CAMERA, Some(i * 150))).collect();
    frames.extend((0..4).map(|i| frame(2, CAMERA, Some(600 + i * 150))));
    assert_eq!(groups(&frames), vec![vec![0, 1, 2, 3], vec![4, 5, 6, 7]]);
}

#[test]
fn the_same_scene_hours_apart_is_not_a_burst() {
    let frames = [
        frame(1, CAMERA, Some(0)),
        frame(1, CAMERA, Some(3 * 3_600_000)),
        frame(1, CAMERA, Some(6 * 3_600_000)),
    ];
    assert!(groups(&frames).is_empty());
}

#[test]
fn different_scenes_seconds_apart_are_not_a_burst() {
    let frames: Vec<Measure> = (0..5)
        .map(|i| frame(i as u64, CAMERA, Some(i * 400)))
        .collect();
    assert!(groups(&frames).is_empty());
}

#[test]
fn photos_without_a_capture_time_are_never_grouped() {
    let frames = [
        frame(1, CAMERA, None),
        frame(1, CAMERA, None),
        frame(1, CAMERA, Some(0)),
        frame(1, CAMERA, Some(100)),
    ];
    assert_eq!(groups(&frames), vec![vec![2, 3]]);
}

#[test]
fn two_cameras_at_the_same_moment_make_two_bursts_not_one() {
    let mut frames: Vec<Measure> = Vec::new();
    for i in 0..3 {
        frames.push(frame(1, 10, Some(i * 200)));
        frames.push(frame(1, 20, Some(i * 200 + 50)));
    }
    assert_eq!(groups(&frames), vec![vec![0, 2, 4], vec![1, 3, 5]]);
}

#[test]
fn a_lone_photo_among_bursts_is_left_out() {
    let frames = [
        frame(1, CAMERA, Some(0)),
        frame(1, CAMERA, Some(200)),
        frame(2, CAMERA, Some(5_000)),
        frame(3, CAMERA, Some(9_000)),
        frame(3, CAMERA, Some(9_200)),
    ];
    assert_eq!(groups(&frames), vec![vec![0, 1], vec![3, 4]]);
}

#[test]
fn frames_with_the_same_clock_time_keep_the_order_they_came_in() {
    let frames: Vec<Measure> = (0..5)
        .map(|_| frame(1, CAMERA, Some(1_700_000_000_000)))
        .collect();
    assert_eq!(groups(&frames), vec![vec![0, 1, 2, 3, 4]]);
}

#[test]
fn frames_listed_out_of_order_are_grouped_in_shooting_order() {
    let frames = [
        frame(1, CAMERA, Some(900)),
        frame(1, CAMERA, Some(0)),
        frame(1, CAMERA, Some(600)),
        frame(1, CAMERA, Some(300)),
    ];
    assert_eq!(groups(&frames), vec![vec![1, 3, 2, 0]]);
}

#[test]
fn a_gap_of_exactly_the_limit_joins_and_a_millisecond_more_does_not() {
    let joined = [
        frame(1, CAMERA, Some(0)),
        frame(1, CAMERA, Some(MOST_GAP_MS)),
    ];
    assert_eq!(groups(&joined), vec![vec![0, 1]]);
    let apart = [
        frame(1, CAMERA, Some(0)),
        frame(1, CAMERA, Some(MOST_GAP_MS + 1)),
    ];
    assert!(groups(&apart).is_empty());
}

#[test]
fn a_long_slow_sequence_of_one_scene_is_one_burst_while_each_gap_is_short() {
    let frames: Vec<Measure> = (0..12).map(|i| frame(1, CAMERA, Some(i * 1_800))).collect();
    assert_eq!(groups(&frames), vec![(0..12).collect::<Vec<_>>()]);
}

/// A look `share` of the way from one scene to another.
fn between(from: u64, to: u64, share: f32) -> Look {
    let (from, to) = (look(from), look(to));
    let mut cells = from.0;
    for (cell, end) in cells.iter_mut().zip(to.0) {
        *cell = (f32::from(*cell) * (1.0 - share) + f32::from(end) * share) as u8;
    }
    Look(cells)
}

#[test]
fn a_slow_pan_does_not_join_views_that_share_nothing() {
    let frames: Vec<Measure> = (0..=20)
        .map(|i| Measure {
            look: between(1, 2, i as f32 / 20.0),
            ..frame(1, CAMERA, Some(i * 200))
        })
        .collect();
    assert!(
        frames
            .windows(2)
            .all(|pair| pair[0].look.alike(&pair[1].look) >= LEAST_ALIKE),
        "each view is like the one before it"
    );
    let found = groups(&frames);
    assert!(found.len() > 1, "{found:?}");
    for burst in &found {
        let first = &frames[burst[0]].look;
        assert!(
            burst
                .iter()
                .all(|&at| first.shows_view_of(&frames[at].look)),
            "{burst:?}"
        );
    }
}

/// The look of a view of a larger scene, `x` and `y` cells into it.
fn view(x: usize, y: usize) -> Look {
    let mut cells = [128u8; LOOK_LEN];
    for (at, cell) in cells[..LOOK_SIDE * LOOK_SIDE].iter_mut().enumerate() {
        let (x, y) = (x + at % LOOK_SIDE, y + at / LOOK_SIDE);
        *cell = look((y * 64 + x) as u64 + 1).0[0];
    }
    Look(cells)
}

#[test]
fn a_view_moved_a_little_any_way_is_still_the_view_of_the_first_frame() {
    let first = view(10, 10);
    for (x, y) in [(8, 10), (12, 10), (10, 8), (10, 12), (8, 12), (12, 8)] {
        assert!(first.shows_view_of(&view(x, y)), "{x}, {y}");
        assert!(first.alike(&view(x, y)) < LEAST_ALIKE);
    }
    for (x, y) in [(7, 10), (13, 10), (10, 7), (10, 13), (10, 26)] {
        assert!(!first.shows_view_of(&view(x, y)), "{x}, {y}");
    }
}

#[test]
fn pictures_of_different_sizes_are_not_one_burst() {
    let mut other = frame(1, CAMERA, Some(100));
    other.size = (1067, 1600);
    let frames = [frame(1, CAMERA, Some(0)), other];
    assert!(groups(&frames).is_empty());
}

#[test]
fn a_thousand_photos_in_a_row_are_grouped_as_they_were_shot() {
    let frames: Vec<Measure> = (0..1000)
        .map(|i| frame(i / 5, CAMERA, Some(i as i64 * 300)))
        .collect();
    let found = groups(&frames);
    assert_eq!(found.len(), 200);
    assert!(found.iter().all(|burst| burst.len() == 5));
}

#[test]
fn grouping_takes_time_in_proportion_to_the_number_of_photos() {
    // Comparing every pair would be 400 million likenesses.
    let frames: Vec<Measure> = (0..20_000)
        .map(|i| frame(1, CAMERA, Some(i * 100)))
        .collect();
    let start = Instant::now();
    let found = groups(&frames);
    assert_eq!(found.iter().map(Vec::len).sum::<usize>(), 20_000);
    assert!(start.elapsed().as_secs() < 20, "took {:?}", start.elapsed());
}

#[test]
fn a_long_run_of_one_scene_is_cut_into_bursts_a_page_can_hold() {
    let frames: Vec<Measure> = (0..130).map(|i| frame(1, CAMERA, Some(i * 100))).collect();
    let found = groups(&frames);
    let sizes: Vec<usize> = found.iter().map(Vec::len).collect();
    assert_eq!(sizes, [MOST_FRAMES, MOST_FRAMES, 130 - 2 * MOST_FRAMES]);
    assert_eq!(
        found[1][0], MOST_FRAMES,
        "each part goes on where the last stopped"
    );
}

#[test]
fn a_cut_that_leaves_one_frame_over_leaves_it_alone() {
    let frames: Vec<Measure> = (0..=MOST_FRAMES as i64)
        .map(|i| frame(1, CAMERA, Some(i * 100)))
        .collect();
    let found = groups(&frames);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].len(), MOST_FRAMES);
}

#[test]
fn frames_with_clock_times_at_the_ends_of_time_do_not_overflow() {
    let frames = [
        frame(1, CAMERA, Some(i64::MIN)),
        frame(1, CAMERA, Some(i64::MAX)),
    ];
    assert!(groups(&frames).is_empty());
}

#[test]
fn nothing_to_group_gives_no_bursts() {
    assert!(groups(&[]).is_empty());
    assert!(groups(&[frame(1, CAMERA, Some(0))]).is_empty());
}

#[test]
fn a_look_is_alike_itself_and_not_alike_another_scene() {
    assert!((look(3).alike(&look(3)) - 1.0).abs() < 1e-6);
    assert!(look(3).alike(&look(4)) < LEAST_ALIKE);
}

#[test]
fn a_change_of_exposure_does_not_make_a_look_unalike() {
    let mut brighter = look(9);
    for cell in &mut brighter.0[..LOOK_SIDE * LOOK_SIDE] {
        *cell = (u16::from(*cell) * 3 / 4 + 60) as u8;
    }
    assert!(look(9).alike(&brighter) > 0.95);
}

#[test]
fn two_flat_looks_are_alike_only_when_their_levels_are() {
    let flat = |level: u8| Look([level; LOOK_LEN]);
    assert!(flat(100).alike(&flat(102)) >= LEAST_ALIKE);
    assert!(flat(20).alike(&flat(200)) < LEAST_ALIKE);
    assert!(flat(100).alike(&look(1)) < LEAST_ALIKE);
}

fn acuity_of(octaves_above: f32) -> Acuity {
    Acuity([encode(LEAST_ACUITY * octaves_above.exp2()); GRID * GRID])
}

fn sharp(octaves_above: f32) -> Measure {
    Measure {
        acuity: Some(acuity_of(octaves_above)),
        ..frame(1, CAMERA, Some(0))
    }
}

fn contend(measures: &[Measure]) -> Vec<Contender<'_>> {
    measures
        .iter()
        .map(|measure| Contender {
            measure,
            faces: &[],
        })
        .collect()
}

#[test]
fn the_sharpest_frame_is_suggested_and_a_much_softer_one_is_marked_soft() {
    let frames = [sharp(4.3), sharp(4.6), sharp(3.2), sharp(4.4)];
    let ranking = rank(&contend(&frames));
    assert_eq!(ranking.basis, Basis::Regions);
    assert_eq!(ranking.verdict, Verdict::Suggest(1));
    assert_eq!(
        ranking.marks,
        vec![Mark::Fine, Mark::Sharpest, Mark::Soft, Mark::Fine]
    );
}

#[test]
fn frames_that_cannot_be_told_apart_are_a_tie_and_nothing_is_suggested() {
    let frames = [sharp(4.0), sharp(4.05), sharp(3.0)];
    let ranking = rank(&contend(&frames));
    assert_eq!(ranking.verdict, Verdict::Tie(vec![0, 1]));
    assert_eq!(ranking.marks, vec![Mark::Tied, Mark::Tied, Mark::Soft]);
}

/// The settings the docs give, so that they do not change without the tables made with them.
#[test]
fn a_tenth_of_an_octave_ties_a_quarter_wins_and_half_is_soft() {
    let judged = |below: f32| {
        let ranking = rank(&contend(&[sharp(4.0), sharp(4.0 - below)]));
        (ranking.verdict, ranking.marks[1])
    };
    assert_eq!(judged(0.1), (Verdict::Tie(vec![0, 1]), Mark::Tied));
    assert_eq!(judged(0.25), (Verdict::Suggest(0), Mark::Fine));
    assert_eq!(judged(0.35), (Verdict::Suggest(0), Mark::Fine));
    assert_eq!(judged(0.5), (Verdict::Suggest(0), Mark::Soft));
}

#[test]
fn looks_that_have_only_much_in_common_are_not_one_burst() {
    let near = Measure {
        look: between(1, 2, 0.45),
        ..frame(1, CAMERA, Some(300))
    };
    let first = frame(1, CAMERA, Some(0));
    let alike = first.look.alike(&near.look);
    assert!((0.6..0.8).contains(&alike), "{alike}");
    assert!(groups(&[first, near]).is_empty());
}

#[test]
fn identical_frames_are_a_tie_and_none_is_soft() {
    let frames = [sharp(4.0), sharp(4.0), sharp(4.0)];
    let ranking = rank(&contend(&frames));
    assert_eq!(ranking.verdict, Verdict::Tie(vec![0, 1, 2]));
    assert!(ranking.marks.iter().all(|mark| *mark == Mark::Tied));
}

#[test]
fn a_preview_too_small_to_judge_is_left_out_and_never_called_soft() {
    let small = frame(1, CAMERA, Some(0));
    let frames = [sharp(4.0), small, sharp(2.0)];
    let ranking = rank(&contend(&frames));
    assert_eq!(ranking.verdict, Verdict::Suggest(0));
    assert_eq!(ranking.marks[1], Mark::Left(Skip::TooSmall));
}

#[test]
fn a_burst_with_fewer_than_two_judgeable_frames_gets_no_suggestion() {
    let small = frame(1, CAMERA, Some(0));
    let frames = [sharp(4.0), small, small];
    let ranking = rank(&contend(&frames));
    assert_eq!(ranking.verdict, Verdict::Unjudged);
    assert!(!ranking.marks.contains(&Mark::Sharpest));
}

#[test]
fn a_frame_with_almost_no_edges_is_left_out_rather_than_called_soft() {
    let mut bare = sharp(4.0);
    bare.acuity = Some(Acuity([0; GRID * GRID]));
    let frames = [sharp(4.0), bare, sharp(4.8)];
    let ranking = rank(&contend(&frames));
    assert_eq!(ranking.verdict, Verdict::Suggest(2));
    assert_eq!(ranking.marks[1], Mark::Left(Skip::NoEdges));
}

#[test]
fn a_ranking_follows_its_frames_as_others_leave_and_never_moves_a_suggestion_to_another() {
    let frames = [sharp(3.0), sharp(4.6), sharp(4.3), sharp(4.3)];
    let ranked = rank(&contend(&frames));
    assert_eq!(ranked.verdict, Verdict::Suggest(1));
    let mut without_the_first = ranked.clone();
    without_the_first.keep(&[1, 2, 3]);
    assert_eq!(without_the_first.verdict, Verdict::Suggest(0));
    assert_eq!(
        without_the_first.marks,
        [Mark::Sharpest, Mark::Fine, Mark::Fine]
    );
    let mut without_the_best = ranked;
    without_the_best.keep(&[0, 2, 3]);
    assert_eq!(without_the_best.verdict, Verdict::Gone);
    assert_eq!(without_the_best.marks, [Mark::Soft, Mark::Fine, Mark::Fine]);
}

#[test]
fn a_tie_that_loses_all_but_one_of_its_frames_is_not_a_win_for_the_last() {
    let frames = [sharp(4.0), sharp(4.0), sharp(4.0), sharp(3.7)];
    let ranked = rank(&contend(&frames));
    assert_eq!(ranked.verdict, Verdict::Tie(vec![0, 1, 2]));
    let mut two = ranked.clone();
    two.keep(&[1, 2, 3]);
    assert_eq!(two.verdict, Verdict::Tie(vec![0, 1]));
    let mut one = ranked;
    one.keep(&[2, 3]);
    assert_eq!(one.verdict, Verdict::Gone);
    assert_eq!(one.marks, [Mark::Fine, Mark::Fine]);
    let moved = [with_patch(3.0, 5.0, 4), with_patch(5.0, 3.0, 4), sharp(4.8)];
    let mut left = rank(&contend(&moved));
    left.keep(&[1, 2]);
    assert_eq!(left.verdict, Verdict::Gone);
    assert_eq!(left.marks, [Mark::Fine, Mark::Fine]);
}

fn face(x: f32) -> Region {
    Region {
        x,
        y: 0.2,
        width: 0.25,
        height: 0.35,
    }
}

fn paint(acuity: &mut Acuity, region: &Region, octaves_above: f32) {
    let cell = |fraction: f32| (fraction * GRID as f32) as usize;
    for y in cell(region.y)..=cell(region.y + region.height) {
        for x in cell(region.x)..=cell(region.x + region.width) {
            acuity.0[y * GRID + x] = encode(LEAST_ACUITY * octaves_above.exp2());
        }
    }
}

/// `outside` octaves everywhere but under `face`, where it is `inside`.
fn with_face(outside: f32, inside: f32, face: &Region) -> Measure {
    let mut acuity = acuity_of(outside);
    paint(&mut acuity, face, inside);
    Measure {
        acuity: Some(acuity),
        ..frame(1, CAMERA, Some(0))
    }
}

fn with_faces<'a>(measure: &'a Measure, faces: &'a [Region]) -> Contender<'a> {
    Contender { measure, faces }
}

#[test]
fn a_soft_face_loses_to_a_sharp_one_even_when_its_background_is_sharper() {
    let at = face(0.4);
    let frames = [with_face(6.0, 3.0, &at), with_face(3.0, 5.0, &at)];
    let faces = [at];
    let ranking = rank(&[
        with_faces(&frames[0], &faces),
        with_faces(&frames[1], &faces),
    ]);
    assert_eq!(ranking.basis, Basis::Faces);
    assert_eq!(ranking.verdict, Verdict::Suggest(1));
    assert_eq!(ranking.marks[0], Mark::Soft);
}

/// Sharp by `inside` octaves in a patch of `cells` in a row and by `outside` everywhere else.
fn with_patch(outside: f32, inside: f32, cells: usize) -> Measure {
    let mut acuity = acuity_of(outside);
    for x in 0..cells {
        acuity.0[10 * GRID + 8 + x] = encode(LEAST_ACUITY * inside.exp2());
    }
    Measure {
        acuity: Some(acuity),
        ..frame(1, CAMERA, Some(0))
    }
}

#[test]
fn a_frame_focused_on_a_small_subject_and_one_focused_behind_it_get_no_suggestion() {
    let frames = [with_patch(3.0, 5.0, 4), with_patch(5.0, 3.0, 4), sharp(2.0)];
    let ranking = rank(&contend(&frames));
    assert_eq!(ranking.basis, Basis::Regions);
    assert_eq!(ranking.verdict, Verdict::Differs(vec![0, 1]));
    assert_eq!(
        ranking.marks,
        [Mark::Differs, Mark::Differs, Mark::Soft],
        "only the frame softer everywhere is soft"
    );
}

#[test]
fn a_subject_blurred_until_little_of_it_has_edges_still_shows_that_focus_moved() {
    let blurred_to = |edges: &[usize]| {
        let mut behind = with_patch(5.0, 1.5, 4);
        for x in (0..4).filter(|x| !edges.contains(x)) {
            behind.acuity.as_mut().unwrap().0[10 * GRID + 8 + x] = 0;
        }
        behind
    };
    let verdict =
        |inside: f32, behind| rank(&contend(&[with_patch(3.0, inside, 4), behind])).verdict;
    assert_eq!(verdict(5.0, blurred_to(&[2])), Verdict::Differs(vec![0, 1]));
    assert_eq!(
        verdict(5.0, blurred_to(&[])),
        Verdict::Suggest(1),
        "an edge that moved to other cells leaves such a gap too"
    );
    assert_eq!(
        verdict(2.3, blurred_to(&[2])),
        Verdict::Suggest(1),
        "faint edges the other frame lacks do not say where focus was"
    );
}

#[test]
fn a_frame_softer_everywhere_is_soft_and_the_sharper_one_suggested() {
    let frames = [with_patch(5.0, 5.4, 4), with_patch(4.0, 4.6, 4)];
    let ranking = rank(&contend(&frames));
    assert_eq!(ranking.verdict, Verdict::Suggest(0));
    assert_eq!(ranking.marks[1], Mark::Soft);
}

#[test]
fn cells_that_are_sharper_here_and_there_do_not_say_that_focus_moved() {
    let mut scattered = sharp(4.0);
    for at in 0..12 {
        let cell = (at / 4 * 8) * GRID + at % 4 * 6;
        scattered.acuity.as_mut().unwrap().0[cell] = encode(LEAST_ACUITY * 32.0);
    }
    let frames = [scattered, sharp(4.45)];
    let ranking = rank(&contend(&frames));
    assert!(
        !matches!(ranking.verdict, Verdict::Differs(_)),
        "{:?}",
        ranking.verdict
    );
    let two = [with_patch(3.0, 5.0, LEAST_PATCH - 1), sharp(4.5)];
    assert_eq!(rank(&contend(&two)).verdict, Verdict::Suggest(1));
    let three = [with_patch(3.0, 5.0, LEAST_PATCH), sharp(4.5)];
    assert_eq!(rank(&contend(&three)).verdict, Verdict::Differs(vec![0, 1]));
}

#[test]
fn a_patch_at_one_edge_of_the_picture_does_not_go_on_at_the_other() {
    let mut split = sharp(3.0);
    let cells = &mut split.acuity.as_mut().unwrap().0;
    cells[5 * GRID - 1] = encode(LEAST_ACUITY * 32.0);
    cells[5 * GRID] = encode(LEAST_ACUITY * 32.0);
    cells[6 * GRID] = encode(LEAST_ACUITY * 32.0);
    let frames = [split, sharp(4.5)];
    assert_eq!(rank(&contend(&frames)).verdict, Verdict::Suggest(1));
}

#[test]
fn where_the_faces_are_known_focus_elsewhere_changes_nothing() {
    let at = face(0.4);
    let frames = [with_face(6.0, 3.0, &at), with_face(3.0, 5.0, &at)];
    assert_eq!(
        rank(&contend(&frames)).verdict,
        Verdict::Differs(vec![0, 1])
    );
    let faces = [at];
    let ranking = rank(&[
        with_faces(&frames[0], &faces),
        with_faces(&frames[1], &faces),
    ]);
    assert_eq!(ranking.verdict, Verdict::Suggest(1));
}

#[test]
fn a_frame_where_the_face_turned_away_is_left_out_not_called_soft() {
    let at = face(0.4);
    let frames = [
        with_face(3.0, 5.0, &at),
        with_face(3.0, 4.0, &at),
        with_face(3.0, 1.0, &at),
    ];
    let faces = [at];
    let ranking = rank(&[
        with_faces(&frames[0], &faces),
        with_faces(&frames[1], &faces),
        with_faces(&frames[2], &[]),
    ]);
    assert_eq!(ranking.basis, Basis::Faces);
    assert_eq!(ranking.verdict, Verdict::Suggest(0));
    assert_eq!(ranking.marks[2], Mark::Left(Skip::NoFace));
}

#[test]
fn with_a_face_in_only_one_frame_the_burst_is_judged_by_regions() {
    let at = face(0.4);
    let frames = [with_face(3.0, 5.0, &at), sharp(3.0)];
    let faces = [at];
    let ranking = rank(&[with_faces(&frames[0], &faces), with_faces(&frames[1], &[])]);
    assert_eq!(ranking.basis, Basis::Regions);
}

#[test]
fn a_face_too_small_to_judge_does_not_count() {
    let tiny = Region {
        x: 0.4,
        y: 0.4,
        width: 0.02,
        height: 0.03,
    };
    let frames = [sharp(4.0), sharp(2.0)];
    let faces = [tiny];
    let ranking = rank(&[
        with_faces(&frames[0], &faces),
        with_faces(&frames[1], &faces),
    ]);
    assert_eq!(ranking.basis, Basis::Regions);
    assert_eq!(ranking.verdict, Verdict::Suggest(0));
}

#[test]
fn the_larger_face_counts_for_more_than_a_small_one_in_the_same_frame() {
    let big = Region {
        x: 0.1,
        y: 0.1,
        width: 0.4,
        height: 0.5,
    };
    let small = Region {
        x: 0.7,
        y: 0.2,
        width: 0.1,
        height: 0.12,
    };
    let mut a = acuity_of(2.0);
    let mut b = acuity_of(2.0);
    paint(&mut a, &big, 5.0);
    paint(&mut a, &small, 2.0);
    paint(&mut b, &big, 4.0);
    paint(&mut b, &small, 5.0);
    let frames = [
        Measure {
            acuity: Some(a),
            ..frame(1, CAMERA, Some(0))
        },
        Measure {
            acuity: Some(b),
            ..frame(1, CAMERA, Some(0))
        },
    ];
    let faces = [big, small];
    let ranking = rank(&[
        with_faces(&frames[0], &faces),
        with_faces(&frames[1], &faces),
    ]);
    assert_eq!(ranking.verdict, Verdict::Suggest(0));
}

#[test]
fn stored_acuity_keeps_its_order_and_survives_odd_numbers() {
    let mut last = 0;
    for step in 0..400 {
        let stored = encode(0.001 * 1.02f32.powi(step));
        assert!(stored >= last);
        last = stored;
    }
    assert_eq!(encode(f32::NAN), 1);
    assert_eq!(encode(f32::INFINITY), 1);
    assert_eq!(encode(-3.0), 1);
    assert_eq!(encode(0.0), 1);
    assert_eq!(encode(1e9), 255);
}

#[test]
fn a_step_of_stored_acuity_is_a_twenty_fourth_of_an_octave() {
    let one = octaves(encode(0.1));
    let two = octaves(encode(0.2));
    assert!((two - one - 1.0).abs() < 1.5 / STEPS);
}
