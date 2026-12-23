//! The calls of the C adapter.
#![allow(dead_code)]
use shiki_host_providers::op::{Arg, Cell, Op, ReplyView, Text};
use std::{
    ptr::{null, null_mut},
    sync::atomic::AtomicU32,
};

pub const OK: u32 = 0;
pub const ARGUMENT: u32 = 2;
pub const INVALID: u32 = 3;
pub const FAILED: u32 = 8;

pub type Begin = unsafe extern "C" fn(u64, *const AtomicU32, *const Arg, u64, *mut *mut Op) -> u32;
unsafe extern "C" {
    pub fn shiki_host_v2_op_wait(op: *mut Op, task: u64, suspend: u32) -> u32;
    pub fn shiki_host_v2_op_reply(op: *mut Op, out: *mut ReplyView, error: *mut Text) -> u32;
    pub fn shiki_host_v2_op_rows(op: *const Op, cells: *mut *const Cell, rows: *mut u64) -> u32;
    pub fn shiki_host_v2_op_drop(op: *mut Op);
    pub fn shiki_host_v2_resource_release(handle: u64) -> u32;
    pub fn shiki_host_v2_resource_counters(resources: *mut u64, operations: *mut u64) -> u32;
}
macro_rules! begins {
    ($($name:ident),*) => {
        unsafe extern "C" { $(pub fn $name(task: u64, cancel: *const AtomicU32, args: *const Arg, count: u64, out: *mut *mut Op) -> u32;)* }
    };
}
pub const NONE: Text = Text {
    data: null(),
    len: 0,
};
pub fn raw(bytes: &[u8]) -> Text {
    Text {
        data: bytes.as_ptr(),
        len: bytes.len() as u64,
    }
}
pub fn arg() -> Arg {
    Arg {
        handle: 0,
        number: 0,
        text: NONE,
        items: null(),
        cells: null(),
        count: 0,
    }
}
pub fn text(s: &[u8]) -> Arg {
    Arg {
        text: raw(s),
        ..arg()
    }
}
pub fn handle(handle: u64) -> Arg {
    Arg { handle, ..arg() }
}
pub fn number(number: i64) -> Arg {
    Arg { number, ..arg() }
}

pub struct Pending(pub *mut Op);
impl Drop for Pending {
    fn drop(&mut self) {
        unsafe { shiki_host_v2_op_drop(self.0) };
    }
}

pub fn start(begin: Begin, args: &[Arg]) -> Pending {
    let mut op = null_mut();
    let status = unsafe { begin(0, null(), args.as_ptr(), args.len() as u64, &mut op) };
    assert_eq!(status, OK);
    Pending(op)
}

#[derive(Debug, PartialEq)]
pub struct Reply {
    pub some: bool,
    pub number: i64,
    pub handle: u64,
    pub body: Vec<u8>,
}

pub fn finish(op: Pending) -> Result<Reply, String> {
    let owned = |t: &Text| match t.len {
        0 => vec![],
        n => unsafe { std::slice::from_raw_parts(t.data, n as usize) }.to_vec(),
    };
    let mut view = std::mem::MaybeUninit::<ReplyView>::uninit();
    let mut error = NONE;
    unsafe {
        assert_eq!(shiki_host_v2_op_wait(op.0, 0, 0), OK);
        match shiki_host_v2_op_reply(op.0, view.as_mut_ptr(), &mut error) {
            OK => {
                let view = view.assume_init();
                Ok(Reply {
                    some: view.some != 0,
                    number: view.number,
                    handle: view.handle,
                    body: owned(&view.body),
                })
            }
            FAILED => Err(String::from_utf8(owned(&error)).unwrap()),
            status => panic!("status {status}"),
        }
    }
}

pub fn call(begin: Begin, args: &[Arg]) -> Result<Reply, String> {
    finish(start(begin, args))
}

pub fn live() -> (u64, u64) {
    let (mut resources, mut operations) = (9, 9);
    assert_eq!(
        unsafe { shiki_host_v2_resource_counters(&mut resources, &mut operations) },
        OK
    );
    (resources, operations)
}

pub fn null_cell() -> Cell {
    Cell {
        kind: Cell::NULL,
        reserved: 0,
        number: 0,
        real: 0.0,
        text: NONE,
    }
}

/// More bytes than a Rust slice may have.
pub fn huge(bytes: &[u8]) -> Text {
    Text {
        len: isize::MAX as u64 + 1,
        ..raw(bytes)
    }
}
