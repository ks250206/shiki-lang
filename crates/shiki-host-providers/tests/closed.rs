//! Calls before any executor was opened report INVALID (3) and never unwind
//! into C. This file is its own process: opening is permanent.
use shiki_host_providers::*;
use std::ptr::{null, null_mut};

#[test]
fn messages_need_an_open_executor() {
    const INVALID: u32 = 3;
    let mut value = 0u64;
    let item = ItemArg {
        data: std::ptr::from_mut(&mut value).cast(),
        cost: 8,
        edges: null(),
        edge_count: 0,
    };
    let (mut channel, mut gate, mut topic, mut made) = (0, 0, 0, 0);
    unsafe {
        assert_eq!(shiki_host_v2_channel_new(1, &mut channel, null_mut()), 0);
        assert_eq!(
            shiki_host_v2_channel_send(1, channel, &item, 1, null_mut()),
            INVALID
        );
        assert_eq!(
            shiki_host_v2_topic_new(1, 1, &item, &mut made, null_mut()),
            INVALID
        );
        assert_eq!(
            shiki_host_v2_topic_new(1, 0, null(), &mut topic, null_mut()),
            0
        );
        assert_eq!(
            shiki_host_v2_topic_send(topic, &item, null_mut(), null_mut()),
            INVALID
        );
        assert_eq!(
            shiki_host_v2_gate_new(1, &item, &mut made, null_mut()),
            INVALID
        );
        assert_eq!(shiki_host_v2_gate_new(1, null(), &mut gate, null_mut()), 0);
        assert_eq!(shiki_host_v2_gate_write(gate, &item, null_mut()), INVALID);
        assert_eq!(
            shiki_host_v2_task_spawn(1, item.data, &Default::default()),
            INVALID
        );
    }
    assert_eq!(shiki_host_v2_task_group(1, 0, 1, 0, 0), 2);
    assert_eq!(shiki_host_v2_task_block(1), INVALID);
    assert_eq!(shiki_host_v2_executor_close(1), 5);
    for handle in [channel, gate, topic] {
        assert_eq!(shiki_host_v2_release(handle), 0);
    }
    let mut c = std::mem::MaybeUninit::<Counters>::uninit();
    assert_eq!(unsafe { shiki_host_v2_counters(c.as_mut_ptr()) }, 0);
    let c = unsafe { c.assume_init() };
    assert_eq!((c.tasks, c.handles, c.items), (0, 0, 0));
}
