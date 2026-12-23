//! Which sightings are the same individual.

use rayon::prelude::*;

use crate::Embedding;
use crate::embedding::dot;

/// How alike two sightings must be, as cosines. What suits depends on the model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thresholds {
    /// For one to be given a name already known.
    pub name: f32,
    /// For strangers to be put together, on average over the two groups.
    pub join: f32,
    /// How much more alike it must be to its name than to the next one.
    pub lead: f32,
}

/// Someone with a name.
#[derive(Clone, Debug, Default)]
pub struct Known {
    /// The sightings the user said are them, by index.
    pub confirmed: Vec<usize>,
    /// The ones the user said are not.
    pub refused: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grouping {
    /// For each of the known, the sightings that look like them, most alike first. Confirmed
    /// ones are not repeated.
    pub alike: Vec<Vec<usize>>,
    /// Sightings of the same stranger, the largest group first. One seen once is in none.
    pub strangers: Vec<Vec<usize>>,
}

/// How many of a known one's confirmed sightings vote on a new one: enough to outvote one
/// wrong or odd one, few enough that a profile need not look like every portrait.
const VOTES: usize = 3;
/// How many of its nearest a stranger may be joined through.
const NEIGHBOURS: usize = 24;

/// Sorts `seen` into the `known` and groups of strangers. The same input always gives the
/// same groups.
pub fn group(seen: &[&Embedding], known: &[Known], limits: Thresholds) -> Grouping {
    let mut free = vec![true; seen.len()];
    for &i in known.iter().flat_map(|k| &k.confirmed) {
        free[i] = false;
    }
    let named: Vec<Option<(usize, f32)>> = (0..seen.len())
        .into_par_iter()
        .map(|i| free[i].then(|| name(i, seen, known, limits)).flatten())
        .collect();
    let mut alike: Vec<Vec<(usize, f32)>> = vec![Vec::new(); known.len()];
    for (i, name) in named.iter().enumerate() {
        if let Some((who, likeness)) = *name {
            alike[who].push((i, likeness));
            free[i] = false;
        }
    }
    let strangers: Vec<usize> = (0..seen.len()).filter(|&i| free[i]).collect();
    Grouping {
        alike: alike
            .into_iter()
            .map(|mut found| {
                found.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                found.into_iter().map(|(i, _)| i).collect()
            })
            .collect(),
        strangers: join(&strangers, seen, limits.join),
    }
}

/// Which of the known sighting `i` is, and how alike they are.
fn name(
    i: usize,
    seen: &[&Embedding],
    known: &[Known],
    limits: Thresholds,
) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    let mut next = f32::NEG_INFINITY;
    for (who, person) in known.iter().enumerate() {
        let mut top = [f32::NEG_INFINITY; VOTES];
        for &c in &person.confirmed {
            let likeness = seen[i].similarity(seen[c]);
            if likeness > top[VOTES - 1] {
                top[VOTES - 1] = likeness;
                top.sort_by(|a, b| b.total_cmp(a));
            }
        }
        let votes = person.confirmed.len().min(VOTES);
        if votes == 0 {
            continue;
        }
        let likeness = top[..votes].iter().sum::<f32>() / votes as f32;
        match best {
            Some((_, most)) if likeness <= most => next = next.max(likeness),
            _ => {
                next = best.map_or(next, |(_, most)| most);
                best = Some((who, likeness));
            }
        }
    }
    best.filter(|&(who, likeness)| {
        likeness >= limits.name
            && likeness - next >= limits.lead
            && !known[who].refused.contains(&i)
    })
}

/// A group being built: its members and the sum of their unit vectors. The dot product of
/// two sums over the product of their sizes is the average likeness across the groups.
struct Cluster {
    members: Vec<usize>,
    sum: Vec<f32>,
}

/// Joins the closest first, as long as the two groups are alike on average, so one blurred
/// face between two people does not chain them together.
fn join(strangers: &[usize], seen: &[&Embedding], limit: f32) -> Vec<Vec<usize>> {
    let scales: Vec<f32> = strangers.iter().map(|&i| seen[i].scale()).collect();
    let mut pairs: Vec<(f32, usize, usize)> = (0..strangers.len())
        .into_par_iter()
        .flat_map_iter(|a| {
            let one = seen[strangers[a]].values();
            let mut near: Vec<(f32, usize)> = (0..strangers.len())
                .filter(|&b| b != a)
                .filter_map(|b| {
                    let other = seen[strangers[b]].values();
                    if one.len() != other.len() {
                        return None;
                    }
                    let likeness = dot(one, other) as f32 * scales[a] * scales[b];
                    (likeness >= limit).then_some((likeness, b))
                })
                .collect();
            near.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)));
            near.truncate(NEIGHBOURS);
            near.into_iter()
                .map(move |(likeness, b)| (likeness, a.min(b), a.max(b)))
        })
        .collect();
    pairs.sort_by(|x, y| y.0.total_cmp(&x.0).then((x.1, x.2).cmp(&(y.1, y.2))));
    pairs.dedup();

    let mut clusters: Vec<Option<Cluster>> = strangers
        .iter()
        .zip(&scales)
        .map(|(&i, scale)| {
            Some(Cluster {
                members: vec![i],
                sum: seen[i]
                    .values()
                    .iter()
                    .map(|&v| f32::from(v) * scale)
                    .collect(),
            })
        })
        .collect();
    let mut home: Vec<usize> = (0..strangers.len()).collect();
    for (_, a, b) in pairs {
        let (a, b) = (root(&mut home, a), root(&mut home, b));
        if a == b {
            continue;
        }
        let (Some(one), Some(other)) = (&clusters[a], &clusters[b]) else {
            continue;
        };
        let across: f32 = one.sum.iter().zip(&other.sum).map(|(x, y)| x * y).sum();
        if across < limit * (one.members.len() * other.members.len()) as f32 {
            continue;
        }
        let (into, from) = if one.members.len() >= other.members.len() {
            (a, b)
        } else {
            (b, a)
        };
        if let (Some(moved), Some(kept)) = (clusters[from].take(), &mut clusters[into]) {
            kept.members.extend(moved.members);
            for (sum, value) in kept.sum.iter_mut().zip(moved.sum) {
                *sum += value;
            }
            home[from] = into;
        }
    }
    let mut groups: Vec<Vec<usize>> = clusters
        .into_iter()
        .flatten()
        .filter(|cluster| cluster.members.len() > 1)
        .map(|mut cluster| {
            cluster.members.sort_unstable();
            cluster.members
        })
        .collect();
    groups.sort_by(|a, b| b.len().cmp(&a.len()).then(a[0].cmp(&b[0])));
    groups
}

fn root(home: &mut [usize], mut at: usize) -> usize {
    while home[at] != at {
        home[at] = home[home[at]];
        at = home[at];
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Thresholds = Thresholds {
        name: 0.5,
        join: 0.5,
        lead: 0.05,
    };

    /// A vector pointing along `parts`, each an axis and how much of it.
    fn toward(parts: &[(usize, f32)]) -> Embedding {
        let mut vector = [0.0; 16];
        for &(axis, amount) in parts {
            vector[axis] = amount;
        }
        Embedding::new(&vector).unwrap()
    }

    fn grouped(seen: &[Embedding], known: &[Known]) -> Grouping {
        group(&seen.iter().collect::<Vec<_>>(), known, LIMITS)
    }

    #[test]
    fn two_strangers_are_told_apart_and_a_passer_by_is_in_no_group() {
        let seen = [
            toward(&[(0, 1.0), (2, 0.2)]),
            toward(&[(1, 1.0), (3, 0.2)]),
            toward(&[(0, 1.0), (4, 0.3)]),
            toward(&[(1, 1.0), (5, 0.3)]),
            toward(&[(0, 1.0)]),
            toward(&[(9, 1.0)]),
        ];
        let found = grouped(&seen, &[]);
        assert_eq!(found.strangers, [vec![0, 2, 4], vec![1, 3]]);
    }

    #[test]
    fn one_face_between_two_people_does_not_merge_them() {
        let mut seen: Vec<Embedding> = (2..6).map(|i| toward(&[(0, 1.0), (i, 0.2)])).collect();
        seen.extend((6..10).map(|i| toward(&[(1, 1.0), (i, 0.2)])));
        seen.push(toward(&[(0, 1.0), (1, 1.0)]));
        let found = grouped(&seen, &[]);
        assert_eq!(found.strangers.len(), 2, "{found:?}");
        assert!(found.strangers.iter().all(|g| g.len() <= 5));
    }

    #[test]
    fn a_known_person_is_found_again_most_alike_first() {
        let seen = [
            toward(&[(0, 1.0)]),
            toward(&[(0, 1.0), (3, 0.8)]),
            toward(&[(0, 1.0), (3, 0.1)]),
            toward(&[(1, 1.0)]),
        ];
        let known = [Known {
            confirmed: vec![0],
            refused: vec![],
        }];
        let found = grouped(&seen, &known);
        assert_eq!(found.alike, [vec![2, 1]]);
        assert!(found.strangers.is_empty());
    }

    #[test]
    fn someone_the_user_said_is_not_her_is_not_offered_as_her_again() {
        let seen = [toward(&[(0, 1.0)]), toward(&[(0, 1.0), (3, 0.1)])];
        let known = [Known {
            confirmed: vec![0],
            refused: vec![1],
        }];
        assert_eq!(grouped(&seen, &known).alike, [Vec::<usize>::new()]);
    }

    #[test]
    fn a_face_as_like_one_as_the_other_gets_neither_name() {
        let seen = [
            toward(&[(0, 1.0)]),
            toward(&[(1, 1.0)]),
            toward(&[(0, 1.0), (1, 1.0)]),
        ];
        let known = [0, 1].map(|i| Known {
            confirmed: vec![i],
            refused: vec![],
        });
        for order in [[0, 1], [1, 0]] {
            let known = order.map(|i| known[i].clone());
            assert_eq!(
                grouped(&seen, &known).alike,
                [vec![], vec![]] as [Vec<usize>; 2]
            );
        }
    }

    #[test]
    fn a_name_with_no_sightings_left_attracts_nobody() {
        let seen = [toward(&[(0, 1.0)]), toward(&[(0, 1.0)])];
        let found = grouped(&seen, &[Known::default()]);
        assert_eq!(found.alike, [Vec::<usize>::new()]);
        assert_eq!(found.strangers, [vec![0, 1]]);
    }

    #[test]
    fn nobody_seen_gives_no_groups() {
        assert_eq!(grouped(&[], &[]), Grouping::default());
    }
}
