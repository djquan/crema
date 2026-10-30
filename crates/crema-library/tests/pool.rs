mod common;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use common::TempDir;
use crema_core::{Asset, AssetId, EditParams, File, SidecarName};
use crema_library::{
    JobPanicked, PoolResults, PriorityPool, ThumbCache, ThumbError, ThumbSource, Work,
    thumb_workers,
};

fn id(n: usize) -> AssetId {
    Asset::Single {
        file: File::new(PathBuf::from(format!("/p/{n}.jpg"))).unwrap(),
        sidecar: SidecarName::Stem,
    }
    .id()
}

/// Holds every job until opened, and reports each job as it starts.
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
    started: Mutex<Sender<usize>>,
}

impl Gate {
    fn new() -> (Arc<Gate>, Receiver<usize>) {
        let (tx, rx) = mpsc::channel();
        let gate = Gate {
            open: Mutex::new(false),
            opened: Condvar::new(),
            started: Mutex::new(tx),
        };
        (Arc::new(gate), rx)
    }

    fn pass(&self, n: usize) -> usize {
        let _ = self.started.lock().unwrap().send(n);
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
        n
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
}

/// A pool whose `workers` threads are each parked inside a blocker job, so everything
/// requested afterwards waits in the queue until the gate opens.
fn parked(workers: usize) -> (PriorityPool<usize>, PoolResults<usize, usize>, Arc<Gate>) {
    let (gate, started) = Gate::new();
    let worker_gate = Arc::clone(&gate);
    let (pool, results) = PriorityPool::new(workers, move |&n: &usize| worker_gate.pass(n));
    for blocker in 0..workers {
        pool.request(id(1000 + blocker), 0, 1000 + blocker);
    }
    for _ in 0..workers {
        started
            .recv_timeout(Duration::from_secs(5))
            .expect("blocker started");
    }
    assert_eq!(pool.pending(), 0);
    (pool, results, gate)
}

fn drain(pool: PriorityPool<usize>, results: PoolResults<usize, usize>, gate: &Gate) -> Vec<usize> {
    gate.open();
    pool.finish();
    results
        .iter()
        .map(|(asset, n)| {
            let n = n.expect("no job panics");
            assert_eq!(asset, id(n), "result carries its asset's id");
            n
        })
        .filter(|n| *n < 1000)
        .collect()
}

#[test]
fn without_a_viewport_jobs_run_top_down() {
    let (pool, results, gate) = parked(1);
    for n in [5, 2, 9, 0, 7] {
        pool.request(id(n), n, n);
    }
    assert_eq!(drain(pool, results, &gate), vec![0, 2, 5, 7, 9]);
}

#[test]
fn jobs_run_nearest_the_viewport_first_and_far_ones_are_dropped() {
    let (pool, results, gate) = parked(1);
    for n in 0..20 {
        pool.request(id(n), n, n);
    }
    assert_eq!(pool.pending(), 20);
    pool.reprioritize(10..12);
    assert_eq!(
        pool.pending(),
        6,
        "8..=13 is the viewport plus one screen each way"
    );
    assert_eq!(drain(pool, results, &gate), vec![10, 11, 9, 12, 8, 13]);
}

#[test]
fn requests_after_a_reprioritize_are_ranked_against_the_viewport() {
    let (pool, results, gate) = parked(1);
    pool.reprioritize(50..60);
    for n in [0, 55, 61, 49, 100] {
        pool.request(id(n), n, n);
    }
    assert_eq!(drain(pool, results, &gate), vec![55, 49, 61, 100, 0]);
}

#[test]
fn scrolling_back_and_forth_keeps_only_the_latest_window() {
    let (pool, results, gate) = parked(1);
    for n in 0..100 {
        pool.request(id(n), n, n);
    }
    pool.reprioritize(0..10);
    pool.reprioritize(40..50);
    assert_eq!(
        pool.pending(),
        0,
        "nothing requested lies near 40..50 any more"
    );
    for n in 40..50 {
        pool.request(id(n), n, n);
    }
    assert_eq!(drain(pool, results, &gate), (40..50).collect::<Vec<_>>());
}

#[test]
fn a_repeated_request_replaces_the_waiting_one() {
    let (gate, started) = Gate::new();
    let worker_gate = Arc::clone(&gate);
    let (pool, results) = PriorityPool::new(1, move |&(n, label): &(usize, &'static str)| {
        (worker_gate.pass(n), label)
    });
    pool.request(id(1000), 0, (1000, "blocker"));
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    pool.request(id(3), 3, (3, "stale"));
    pool.request(id(4), 4, (4, "four"));
    pool.request(id(3), 1, (3, "fresh"));
    assert_eq!(pool.pending(), 2);
    gate.open();
    pool.finish();
    let got: Vec<(usize, &str)> = results.iter().map(|(_, r)| r.unwrap()).collect();
    assert_eq!(got, vec![(1000, "blocker"), (3, "fresh"), (4, "four")]);
}

#[test]
fn two_workers_run_jobs_at_the_same_time() {
    let (pool, results, gate) = parked(2);
    pool.request(id(1), 1, 1);
    assert_eq!(pool.pending(), 1, "both workers are busy with blockers");
    let finished = drain(pool, results, &gate);
    assert_eq!(finished, vec![1]);
}

#[test]
fn clear_and_drop_discard_jobs_that_have_not_started() {
    let (pool, results, gate) = parked(1);
    for n in 0..10 {
        pool.request(id(n), n, n);
    }
    pool.clear();
    assert_eq!(pool.pending(), 0);
    pool.request(id(42), 0, 42);
    assert_eq!(drain(pool, results, &gate), vec![42]);

    let (started, started_rx) = mpsc::channel();
    let started = Mutex::new(started);
    let (pool, results) = PriorityPool::new(1, move |&n: &usize| {
        if n == 1000 {
            started.lock().unwrap().send(()).unwrap();
            std::thread::sleep(Duration::from_millis(300));
        }
        n
    });
    pool.request(id(1000), 0, 1000);
    started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    for n in 0..10 {
        pool.request(id(n), n, n);
    }
    drop(pool);
    let ran: Vec<usize> = results.iter().map(|(_, n)| n.unwrap()).collect();
    assert_eq!(
        ran,
        vec![1000],
        "only the job in flight, 300 ms of work when the drop began, finishes"
    );
}

#[test]
fn workers_stop_when_the_receiver_is_gone() {
    let (pool, results) = PriorityPool::new(2, |&n: &usize| n);
    drop(results);
    for n in 0..10 {
        pool.request(id(n), n, n);
    }
    pool.finish();
}

#[test]
fn a_panicking_job_delivers_an_error_and_its_worker_carries_on() {
    let (pool, results) = PriorityPool::new(1, |&n: &usize| {
        if n == 3 {
            panic!("job 3 is broken");
        }
        n * 10
    });
    for n in 0..6 {
        pool.request(id(n), n, n);
    }
    pool.finish();
    let got: Vec<(AssetId, Result<usize, JobPanicked<usize>>)> = results.iter().collect();
    let broken = Err(JobPanicked {
        job: 3,
        message: "job 3 is broken".into(),
    });
    assert_eq!(
        got,
        vec![
            (id(0), Ok(0)),
            (id(1), Ok(10)),
            (id(2), Ok(20)),
            (id(3), broken),
            (id(4), Ok(40)),
            (id(5), Ok(50)),
        ],
        "the one worker ran 4 and 5 after 3 panicked with a &str, and the error holds job 3"
    );
}

#[test]
fn every_job_panicking_on_every_worker_still_delivers_each_and_finishes() {
    let (pool, results) = PriorityPool::new(2, |&n: &usize| -> usize { panic!("{}", n) });
    for n in 0..20 {
        pool.request(id(n), n, n);
    }
    pool.finish();
    let mut got: Vec<(AssetId, Result<usize, JobPanicked<usize>>)> = results.iter().collect();
    got.sort_by_key(|(asset, _)| *asset);
    let mut expected: Vec<(AssetId, Result<usize, JobPanicked<usize>>)> = (0..20)
        .map(|n| {
            let message = n.to_string();
            (id(n), Err(JobPanicked { job: n, message }))
        })
        .collect();
    expected.sort_by_key(|(asset, _)| *asset);
    assert_eq!(got, expected);
    assert_eq!(
        JobPanicked {
            job: (),
            message: "boom".into()
        }
        .to_string(),
        "the job panicked: boom"
    );
}

#[test]
fn the_thumbnail_pool_delivers_each_asset_by_id() {
    let files = TempDir::new("pool-files");
    let cache_dir = TempDir::new("pool-cache");
    let assets: Vec<Asset> = ["IMG_4002.JPG", "IMG_3324.HEIC", "P8050110.ORF"]
        .iter()
        .map(|name| Asset::Single {
            file: File::new(files.copy_fixture(name, name)).unwrap(),
            sidecar: SidecarName::Stem,
        })
        .collect();
    let cache = ThumbCache::new(cache_dir.path().join("thumbs"));
    let (pool, results) = PriorityPool::new(thumb_workers(), cache);
    for (index, asset) in assets.iter().enumerate() {
        pool.request(asset.id(), index, (asset.clone(), EditParams::default()));
    }
    pool.finish();
    let by_id: HashMap<AssetId, _> = results.iter().map(|(id, r)| (id, r.unwrap())).collect();
    assert_eq!(by_id.len(), 3);
    let source = |i: usize| by_id[&assets[i].id()].as_ref().map(|t| t.source);
    assert_eq!(source(0).unwrap(), ThumbSource::Encoded);
    assert!(matches!(
        by_id[&assets[1].id()],
        Err(ThumbError::Unsupported { .. })
    ));
    assert_eq!(source(2).unwrap(), ThumbSource::Develop);
}

/// A grid that has not been laid out reports an empty viewport; that must not cost the queue.
#[test]
fn an_empty_viewport_leaves_the_queue_as_it_is() {
    let (pool, results, gate) = parked(1);
    for n in [5, 2, 9, 0, 7] {
        pool.request(id(n), n, n);
    }
    pool.reprioritize(0..0);
    pool.reprioritize(3..3);
    let pending = pool.pending();
    assert_eq!(drain(pool, results, &gate), vec![0, 2, 5, 7, 9]);
    assert_eq!(pending, 5);

    let (pool, results, gate) = parked(1);
    pool.reprioritize(50..60);
    for n in [0, 55, 61, 49, 100] {
        pool.request(id(n), n, n);
    }
    pool.reprioritize(20..20);
    let pending = pool.pending();
    assert_eq!(
        drain(pool, results, &gate),
        vec![55, 49, 61, 100, 0],
        "still ranked against the last real viewport"
    );
    assert_eq!(pending, 5);
}

/// Jobs from 100 up need a heavy run, which waits at the gate; the rest are light.
struct Develops {
    gate: Arc<Gate>,
}

impl Work<usize> for Develops {
    type Output = usize;
    const HEAVY: usize = 2;

    fn light(&self, &n: &usize) -> Option<usize> {
        (n < 100).then_some(n)
    }

    fn heavy(&self, &n: &usize) -> usize {
        if n == 666 {
            panic!("the develop broke");
        }
        self.gate.pass(n)
    }
}

fn develops(
    workers: usize,
) -> (
    PriorityPool<usize>,
    PoolResults<usize, usize>,
    Arc<Gate>,
    Receiver<usize>,
) {
    let (gate, started) = Gate::new();
    let (pool, results) = PriorityPool::new(
        workers,
        Develops {
            gate: Arc::clone(&gate),
        },
    );
    (pool, results, gate, started)
}

#[test]
fn light_jobs_run_past_heavy_ones_waiting_for_a_slot() {
    let (pool, results, gate, started) = develops(3);
    for n in 0..6 {
        pool.request(id(100 + n), n, 100 + n);
    }
    for n in 1..=4 {
        pool.request(id(n), 10 + n, n);
    }
    let mut light: Vec<Option<usize>> = (0..4)
        .map(|_| {
            results
                .recv_timeout(Duration::from_secs(5))
                .ok()
                .map(|(_, n)| n.unwrap())
        })
        .collect();
    let running: Vec<Option<usize>> = (0..2)
        .map(|_| started.recv_timeout(Duration::from_secs(5)).ok())
        .collect();
    let third = started.recv_timeout(Duration::from_millis(100)).ok();
    gate.open();
    pool.finish();
    light.sort_unstable();
    assert_eq!(
        light,
        [1, 2, 3, 4].map(Some),
        "every light job finishes while both heavy slots are held"
    );
    assert!(
        running
            .iter()
            .all(|n| n.is_some_and(|n| (100..106).contains(&n))),
        "two heavy runs at once: {running:?}"
    );
    assert_eq!(third, None, "no third heavy run while two hold the slots");
    let mut rest: Vec<usize> = results.iter().map(|(_, n)| n.unwrap()).collect();
    rest.sort_unstable();
    assert_eq!(rest, (100..106).collect::<Vec<_>>());
}

/// Every job needs a heavy run, which takes `DEVELOP` and reports its start.
struct Sleepy(Mutex<Sender<usize>>);

const DEVELOP: Duration = Duration::from_millis(400);

impl Work<usize> for Sleepy {
    type Output = usize;
    const HEAVY: usize = 2;

    fn light(&self, _: &usize) -> Option<usize> {
        None
    }

    fn heavy(&self, &n: &usize) -> usize {
        let _ = self.0.lock().unwrap().send(n);
        std::thread::sleep(DEVELOP);
        n
    }
}

#[test]
fn dropping_the_pool_waits_only_for_the_heavy_runs_in_flight() {
    let (tx, started) = mpsc::channel();
    let (pool, results) = PriorityPool::new(6, Sleepy(Mutex::new(tx)));
    for n in 0..6 {
        pool.request(id(n), n, n);
    }
    let mut in_flight: Vec<usize> = (0..2)
        .map(|_| started.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect();
    in_flight.sort_unstable();
    let quitting = Instant::now();
    drop(pool);
    let quit = quitting.elapsed();
    assert!(
        quit < DEVELOP * 2,
        "quit waits one round of develops, not all three: {quit:?}"
    );
    let mut ran: Vec<usize> = results.iter().map(|(_, n)| n.unwrap()).collect();
    ran.sort_unstable();
    assert_eq!(ran, in_flight, "only the two heavy runs in flight finish");
    assert_eq!(
        started.try_iter().count(),
        0,
        "no waiting heavy job started"
    );
}

#[test]
fn a_heavy_run_that_panics_frees_its_slot() {
    let (pool, results, gate, _started) = develops(1);
    gate.open();
    for (index, n) in [666, 667, 668].into_iter().enumerate() {
        pool.request(id(n), index, n);
    }
    pool.finish();
    let got: Vec<Result<usize, JobPanicked<usize>>> = results.iter().map(|(_, r)| r).collect();
    assert_eq!(
        got,
        vec![
            Err(JobPanicked {
                job: 666,
                message: "the develop broke".into()
            }),
            Ok(667),
            Ok(668),
        ]
    );
}

type Labelled = (usize, &'static str);

/// Light runs wait at the gate, then hand every job labelled "heavy" to a heavy run.
struct Slow {
    gate: Arc<Gate>,
}

impl Work<Labelled> for Slow {
    type Output = &'static str;
    const HEAVY: usize = 1;

    fn light(&self, &(n, label): &Labelled) -> Option<&'static str> {
        self.gate.pass(n);
        (label != "heavy").then_some(label)
    }

    fn heavy(&self, &(_, label): &Labelled) -> &'static str {
        label
    }
}

/// One worker held in the light run of a job that needs a heavy one, at grid index 5.
fn light_run_out() -> (
    PriorityPool<Labelled>,
    PoolResults<Labelled, &'static str>,
    Arc<Gate>,
) {
    let (gate, started) = Gate::new();
    let (pool, results) = PriorityPool::new(
        1,
        Slow {
            gate: Arc::clone(&gate),
        },
    );
    pool.request(id(1), 5, (1, "heavy"));
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    (pool, results, gate)
}

#[test]
fn a_new_request_while_the_light_run_is_out_replaces_its_heavy_run() {
    let (pool, results, gate) = light_run_out();
    pool.request(id(1), 5, (1, "fresh"));
    gate.open();
    pool.finish();
    let got: Vec<&str> = results.iter().map(|(_, r)| r.unwrap()).collect();
    assert_eq!(got, vec!["fresh"], "the stale job never runs heavy");
}

#[test]
fn a_clear_while_the_light_run_is_out_drops_its_heavy_run() {
    let (pool, results, gate) = light_run_out();
    pool.clear();
    gate.open();
    pool.finish();
    assert_eq!(results.iter().count(), 0, "nothing runs after the clear");
}

#[test]
fn a_light_run_that_comes_back_far_from_the_viewport_drops_its_heavy_run() {
    let (pool, results, gate) = light_run_out();
    pool.reprioritize(100..102);
    gate.open();
    pool.finish();
    assert_eq!(
        results.iter().count(),
        0,
        "index 5 is beyond one screen of 100..102"
    );

    let (pool, results, gate) = light_run_out();
    pool.reprioritize(4..6);
    gate.open();
    pool.finish();
    let got: Vec<&str> = results.iter().map(|(_, r)| r.unwrap()).collect();
    assert_eq!(got, vec!["heavy"], "a job on screen still develops");
}
