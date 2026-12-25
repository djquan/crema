//! Run alone because this test occupies every worker in the global pool.

use std::sync::{Barrier, mpsc};
use std::thread;
use std::time::Duration;

use crema_core::{EditParams, LinearImage};
use crema_pipeline::{OutputSpec, Part, Window, render, render_part};

#[test]
fn the_viewer_can_draw_while_every_background_worker_is_busy() {
    let image = LinearImage::new(192, 128, vec![[0.1, 0.2, 0.3]; 192 * 128]).unwrap();
    let edits = EditParams::default();
    let expected = render(&image, &edits, OutputSpec::Full);
    let gate = Barrier::new(rayon::current_num_threads() + 1);
    let (send, receive) = mpsc::channel();
    let result = thread::scope(|scope| {
        scope.spawn(|| {
            rayon::broadcast(|_| {
                gate.wait();
                gate.wait();
            });
        });
        gate.wait();
        scope.spawn(|| {
            let output = render_part(
                Part::whole(&image),
                &edits,
                (192, 128),
                Window::whole(192, 128),
                false,
            );
            let _ = send.send(output);
        });
        let result = receive.recv_timeout(Duration::from_secs(10));
        gate.wait();
        result
    });
    let drawn = result.expect("the viewer waited for background work to finish");
    assert_eq!(drawn.rgba8, expected.rgba8);
    assert_eq!(drawn.histogram, expected.histogram);
}
