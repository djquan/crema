use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::path::Path;
use std::time::{Duration, Instant};

use crema_core::{Asset, EditParams};
use crema_library::{
    Dirs, PriorityPool, Problem, Root, ThumbCache, ThumbError, ThumbSource, Thumbnail, Work, scan,
    thumb_workers,
};

/// The thumbnail cache's work, timing the run that made each thumbnail. The pixels are dropped
/// at once: results wait until the pool is done, and a library's worth would fill memory.
struct Timed(ThumbCache);

struct Made {
    source: ThumbSource,
    not_cached: Option<String>,
}

fn without_pixels(made: Result<Thumbnail, ThumbError>) -> Result<Made, ThumbError> {
    made.map(|thumb| Made {
        source: thumb.source,
        not_cached: thumb.not_cached,
    })
}

type Job = (Asset, EditParams);

impl Work<Job> for Timed {
    type Output = (Result<Made, ThumbError>, Duration);
    const HEAVY: usize = <ThumbCache as Work<Job>>::HEAVY;

    fn light(&self, job: &Job) -> Option<Self::Output> {
        let started = Instant::now();
        let made = without_pixels(self.0.light(job)?);
        Some((made, started.elapsed()))
    }

    fn heavy(&self, job: &Job) -> Self::Output {
        let started = Instant::now();
        (without_pixels(self.0.heavy(job)), started.elapsed())
    }
}

/// Scans `dir` with its subfolders and makes every thumbnail on `thumb_workers()` pool workers,
/// as the grid would on a cold cache, timing each job. `cache` is the cache base (thumbnails go in
/// `cache/thumbs`); the platform cache directory is the default.
pub fn run(dir: &Path, cache: Option<&Path>) -> Result<(), String> {
    let thumbs = match cache {
        Some(base) => base.join("thumbs"),
        None => Dirs::system()
            .ok_or("no home directory to put the cache in; pass --cache")?
            .thumbs(),
    };
    let started = Instant::now();

    let mut jobs = Vec::new();
    let mut warnings: BTreeMap<&'static str, usize> = BTreeMap::new();
    let roots = [Root {
        path: dir.to_path_buf(),
        subfolders: true,
    }];
    let mut first_batch = None;
    let mut root_error = None;
    scan(&roots, |batch| {
        first_batch.get_or_insert_with(|| started.elapsed());
        for warning in &batch.warnings {
            if warning.path == dir && matches!(warning.problem, Problem::Unlistable(_)) {
                root_error = Some(warning.to_string());
                return ControlFlow::Break(());
            }
            *warnings.entry(problem_label(&warning.problem)).or_default() += 1;
        }
        jobs.extend(batch.assets.into_iter().map(|s| (s.asset, s.meta.edits)));
        ControlFlow::Continue(())
    });
    if let Some(error) = root_error {
        return Err(error);
    }
    let scanned = started.elapsed();

    let edited = jobs.iter().filter(|(_, edits)| edits.any_enabled()).count();
    let workers = thumb_workers();
    let (pool, results) = PriorityPool::new(workers, Timed(ThumbCache::new(thumbs.clone())));
    for (index, (asset, edits)) in jobs.into_iter().enumerate() {
        pool.request(asset.id(), index, (asset, edits));
    }
    pool.finish();

    let mut sources: BTreeMap<ThumbSource, (usize, Duration)> = BTreeMap::new();
    let mut failures: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut total = 0;
    for (_, outcome) in results {
        total += 1;
        match outcome {
            Ok((Ok(thumb), took)) => {
                if let Some(reason) = thumb.not_cached {
                    println!("not cached: {reason}");
                }
                let (count, time) = sources.entry(thumb.source).or_default();
                *count += 1;
                *time += took;
            }
            Ok((Err(e), _)) => failures
                .entry(failure_label(&e))
                .or_default()
                .push(e.to_string()),
            Err(panicked) => failures
                .entry("panicked")
                .or_default()
                .push(panicked.to_string()),
        }
    }
    let wall = started.elapsed();
    let made = wall - scanned;

    println!("{} -> {}", dir.display(), thumbs.display());
    println!(
        "{total} assets ({edited} edited), scan {:.2} s (first batch {:.2} s), thumbnails {:.2} s on {} workers ({:.1} ms each), wall {:.2} s",
        scanned.as_secs_f64(),
        first_batch.unwrap_or_default().as_secs_f64(),
        made.as_secs_f64(),
        workers,
        made.as_secs_f64() * 1000.0 / total.max(1) as f64,
        wall.as_secs_f64(),
    );
    for (source, (count, time)) in &sources {
        println!(
            "  {:<18}{count:>6}  {:>7.1} ms each",
            format!("{source:?}"),
            time.as_secs_f64() * 1000.0 / *count as f64
        );
    }
    let failed: usize = failures.values().map(Vec::len).sum();
    println!("failures {failed}");
    for (reason, messages) in &failures {
        println!("  {reason:<18}{:>6}", messages.len());
        for message in messages.iter().take(3) {
            println!("    {message}");
        }
    }
    if !warnings.is_empty() {
        println!("scan warnings");
        for (label, count) in &warnings {
            println!("  {label:<18}{count:>6}");
        }
    }
    Ok(())
}

fn failure_label(error: &ThumbError) -> &'static str {
    match error {
        ThumbError::Decode(_) => "decode",
        ThumbError::Image { .. } => "image",
        ThumbError::Io { .. } => "io",
    }
}

pub(crate) fn problem_label(problem: &Problem) -> &'static str {
    match problem {
        Problem::Unlistable(_) => "unlistable dir",
        Problem::Unstattable(_) => "vanished file",
        Problem::Sidecar(_) => "bad sidecar",
        Problem::Edits(_) => "bad edits",
        Problem::Exif(_) => "bad exif",
        Problem::Damaged(_) => "damaged",
    }
}
