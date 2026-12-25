//! Run alone because this test occupies every worker in the global pool.

use std::sync::{Barrier, mpsc};
use std::thread;
use std::time::Duration;

use crema_core::{EditParams, LinearGradient, LinearImage, Mask, MaskShape};
use crema_pipeline::{OutputSpec, Part, Window, render, render_part, show_mask};

#[test]
fn the_viewer_can_draw_while_every_background_worker_is_busy() {
    let image = LinearImage::new(192, 128, vec![[0.1, 0.2, 0.3]; 192 * 128]).unwrap();
    let mut edits = EditParams::default();
    edits.masks.enabled = true;
    edits
        .masks
        .params
        .list
        .push(Mask::new(MaskShape::Linear(LinearGradient {
            full: [0.25, 0.5],
            none: [0.75, 0.5],
        })));
    let size = (192, 128);
    let window = Window::whole(192, 128);
    let mut expected = render(&image, &edits, OutputSpec::Full);
    let first = expected.rgba8[0];
    show_mask(&mut expected, size, &edits, 0, size, window);
    assert_ne!(expected.rgba8[0], first);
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
            let mut output = render_part(Part::whole(&image), &edits, size, window, false);
            show_mask(&mut output, size, &edits, 0, size, window);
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
