//! The work on one image, shared between threads.

use std::ops::Range;
use std::panic::resume_unwind;
use std::sync::{LazyLock, Mutex};
use std::thread;

/// Pixels that are worth another thread.
const WORTH: usize = 1 << 17;

/// How many threads an image of `n` pixels gets, at most `most`.
pub(crate) fn threads(n: usize, most: usize) -> usize {
    static CORES: LazyLock<usize> =
        LazyLock::new(|| thread::available_parallelism().map_or(1, |cores| cores.get()));
    let wanted = (n / WORTH).min(most);
    if cfg!(target_arch = "wasm32") || wanted < 2 {
        return 1;
    }
    wanted.min(*CORES)
}

/// How many of `n` things to give out at a time: a few portions per thread,
/// as neither the work nor the cores are equally fast.
pub(crate) fn portion(n: usize, threads: usize) -> usize {
    if threads < 2 {
        return n;
    }
    n.div_ceil(4 * threads)
}

/// The rows of an image of height `h`, as they are given out.
pub(crate) fn bands(h: usize, threads: usize) -> impl Iterator<Item = Range<usize>> + Send {
    let rows = portion(h, threads);
    (0..h).step_by(rows).map(move |y| y..h.min(y + rows))
}

/// Does the `jobs` on `threads` threads, one of them the caller's. Each has
/// a state of its own from `start`. Returns the results in the order of the
/// jobs.
pub(crate) fn parallel<J: Send, S, T: Send>(
    threads: usize,
    jobs: impl Iterator<Item = J> + Send,
    start: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, J) -> T + Sync,
) -> Vec<T> {
    if cfg!(target_arch = "wasm32") || threads < 2 {
        let mut state = start();
        return jobs.map(|job| work(&mut state, job)).collect();
    }
    let queue = Mutex::new(jobs.enumerate());
    let next = || queue.lock().expect("no job panics in the queue").next();
    let worker = || {
        let (mut state, mut done) = (None, Vec::new());
        while let Some((i, job)) = next() {
            done.push((i, work(state.get_or_insert_with(&start), job)));
        }
        done
    };
    let mut done = thread::scope(|scope| {
        let helpers: Vec<_> = (1..threads)
            .map_while(|_| thread::Builder::new().spawn_scoped(scope, worker).ok())
            .collect();
        let mut done = worker();
        for helper in helpers {
            done.extend(helper.join().unwrap_or_else(|panic| resume_unwind(panic)));
        }
        done
    });
    done.sort_unstable_by_key(|&(i, _)| i);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_does_each_job_once_in_order() {
        for threads in [1, 2, 7] {
            for jobs in [0, 1, 5, 200] {
                let mut cells = vec![0; jobs];
                let results = parallel(
                    threads,
                    cells.iter_mut().enumerate(),
                    || 0,
                    |done, (i, cell)| {
                        *cell += 1;
                        *done += 1;
                        (i, *done)
                    },
                );
                assert_eq!(cells, vec![1; jobs], "{jobs} jobs on {threads}");
                assert!(results.iter().map(|r| r.0).eq(0..jobs));
                let firsts = results.iter().filter(|r| r.1 == 1).count();
                assert!(firsts <= threads.min(jobs), "{firsts} states");
            }
        }
    }

    #[test]
    #[should_panic(expected = "job 3")]
    fn parallel_passes_a_panic_on() {
        parallel(4, 0..8, || (), |_, i| assert!(i != 3, "job {i}"));
    }

    #[test]
    fn small_images_get_one_thread() {
        assert_eq!(threads(480 * 320, usize::MAX), 1);
        assert_eq!(threads(4000 * 3000, 1), 1);
        assert_eq!(threads(4000 * 3000, 0), 1);
        assert!(threads(4000 * 3000, 3) <= 3);
    }
}
