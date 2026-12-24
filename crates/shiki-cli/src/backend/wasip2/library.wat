  ;; ADR 0364, section 7. These definitions replace those of the other files
  ;; for a component library. library.rs selects the definitions that a
  ;; library reaches, so no import of a command remains.

  ;; One function for each clock. A world can import only one of them.
  (func (export "shiki_wall_clock") (param i32) (param $out i32) (result i32)
    (local $ret i32)
    local.get $out call $begin local.tee $ret call $wall
    local.get $ret call $nanos i64.store i32.const 0)
  (func (export "shiki_monotonic_clock") (param i32) (param $out i32) (result i32)
    local.get $out call $monotonic i64.store i32.const 0)

  ;; A library has no standard streams (EBADF).
  (func (export "fd_read") (param i32 i32 i32 i32) (result i32) i32.const 8)
  (func (export "fd_write") (param i32 i32 i32 i32) (result i32) i32.const 8)

  ;; A library has no sockets or interruptible I/O scheduler (ADR 0364, #649).
  (func $drop-addresses (param i32))
  (func $drop-tcp (param i32))
  (func $udp-abandon (param i32))
  (func $tcp-step (param i32 i32) (result i32) unreachable)
  (func $dns-step (param i32 i32) (result i32) unreachable)
  (func $dns-finish (param i32) (result i32) unreachable)
  (func $udp-step (param i32 i32) (result i32) unreachable)
  (func $udp-finished (param i32) (result i32) unreachable)
  (func (export "shiki_io_step") (param i32 i32) (result i32) unreachable)
  (func (export "shiki_io_finish") (param i32 i32) (result i32) unreachable)
  (func (export "shiki_io_release") (param i32 i32) (result i32) unreachable)
  (func (export "shiki_io_cancel") (param i32 i32) (result i32) unreachable)
  (func (export "shiki_io_wait") (param i32 i32 i64) (result i32) unreachable)
  (func (export "shiki_io_now") (param i32 i32) (result i32) unreachable)

  ;; Whether the name of a preopen is `shiki-read`, `shiki-create` or
  ;; `shiki-modify` for the descriptors 3, 4 and 5.
  (func $preopen (param $fd i32) (param $p i32) (param $len i32) (result i32)
    local.get $fd i32.const 3 i32.eq if
      local.get $len i32.const 10 i32.ne if i32.const 0 return end
      local.get $p i64.load i64.const 0x65722d696b696873 i64.eq
      local.get $p i32.load16_u offset=8 i32.const 0x6461 i32.eq i32.and return
    end
    local.get $len i32.const 12 i32.ne if i32.const 0 return end
    local.get $p i64.load
    i64.const 0x72632d696b696873 i64.const 0x6f6d2d696b696873
    local.get $fd i32.const 4 i32.eq select i64.eq
    local.get $p i32.load offset=8
    i32.const 0x65746165 i32.const 0x79666964
    local.get $fd i32.const 4 i32.eq select i32.eq i32.and)
  ;; The host chooses the order and can add other directories. Close all but
  ;; the first one with the expected name.
  (func $root (param $fd i32) (result i32)
    (local $ret i32) (local $p i32) (local $count i32) (local $selected i32)
    call $begin local.tee $ret call $preopens
    local.get $ret i32.load local.set $p
    local.get $ret i32.load offset=4 local.set $count
    i32.const -1 local.set $selected
    block $done loop $each
      local.get $count i32.eqz br_if $done
      local.get $fd local.get $p i32.load offset=4 local.get $p i32.load offset=8 call $preopen
      local.get $selected i32.const -1 i32.eq i32.and if
        local.get $p i32.load local.set $selected
      else
        local.get $p i32.load call $close
      end
      local.get $p i32.const 12 i32.add local.set $p
      local.get $count i32.const 1 i32.sub local.set $count br $each
    end end
    local.get $selected)
