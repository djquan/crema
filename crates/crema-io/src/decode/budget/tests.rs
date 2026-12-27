use super::*;

#[test]
fn the_gate_holds_decodes_to_its_budget() {
    static LOCAL: Gate = Gate::new(10);
    let first = LOCAL.admit(6);
    let second = LOCAL.admit(4);
    let (tx, rx) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let _third = LOCAL.admit(1);
        tx.send(()).unwrap();
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(200))
            .is_err(),
        "a full budget makes the next decode wait"
    );
    drop(second);
    rx.recv_timeout(std::time::Duration::from_secs(10))
        .expect("freeing room lets it in");
    waiter.join().unwrap();
    drop(first);
    let alone = LOCAL.admit(1000);
    assert_eq!(alone.cost, 10, "one decode over the budget runs alone");
    drop(alone);
    assert_eq!(LOCAL.queue.lock().unwrap().used, 0);
}

#[test]
fn render_scratch_is_returned_while_the_encoder_keeps_its_pixels() {
    static LOCAL: Gate = Gate::new(10);
    let mut permit = LOCAL.admit(4);
    permit.resize(9);
    assert_eq!(LOCAL.queue.lock().unwrap().used, 9);
    permit.shrink_to(3);
    let next = LOCAL.admit(7);
    assert_eq!(LOCAL.queue.lock().unwrap().used, 10);
    drop(permit);
    assert_eq!(LOCAL.queue.lock().unwrap().used, 7);
    drop(next);
}

#[test]
fn the_gate_admits_in_arrival_order() {
    static LOCAL: Gate = Gate::new(10);
    let holder = LOCAL.admit(1);
    let (tx, rx) = std::sync::mpsc::channel();
    let wait_until_queued = |waiting: u64| {
        while LOCAL.queue.lock().unwrap().issued < waiting {
            std::thread::yield_now();
        }
    };
    let big_tx = tx.clone();
    let big = std::thread::spawn(move || {
        let permit = LOCAL.admit(10);
        big_tx.send("big").unwrap();
        drop(permit);
    });
    wait_until_queued(2);
    let small = std::thread::spawn(move || {
        let permit = LOCAL.admit(1);
        tx.send("small").unwrap();
        drop(permit);
    });
    wait_until_queued(3);
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(200))
            .is_err(),
        "the small decode fits, and still waits behind the big one"
    );
    drop(holder);
    assert_eq!(rx.recv().unwrap(), "big");
    assert_eq!(rx.recv().unwrap(), "small");
    big.join().unwrap();
    small.join().unwrap();
}
