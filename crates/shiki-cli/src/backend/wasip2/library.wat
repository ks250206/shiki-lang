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

  ;; A library has no sockets or task scheduler (ADR 0364, #649).
  ;; Hosted library core modules still declare the shiki_io_* imports when they
  ;; use HTTP, though network_effect invokes synchronous shiki_Http.* directly.
  (func $drop-addresses (param i32))
  (func $drop-tcp (param i32))
  (func $udp-abandon (param i32))
  (func $body-unwatch (param i32) unreachable)
  (func $body-current (param i64) (result i32) unreachable)
  (func $body-save (param i32) unreachable)
  (func $body-drop unreachable)
  (func $unwatch (param i32) unreachable)
  (func $stream-cancel (param i32) unreachable)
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

  ;; Synchronous HTTP client calls for component libraries (ADR 0364, #680).
  ;; Libraries have no cooperative task scheduler (`x.tasks == None`), so
  ;; `network_effect` passes `$s = 0` and expects the completed response
  ;; pointer (or 0 failed / 1 denied) directly without importing clocks.
  (func (export "shiki_Http.get") (param $src i32) (param i32) (result i32)
    local.get $src local.get $src i64.load offset=8 i64.store offset=16
    local.get $src i64.const 0 i64.store offset=24
    local.get $src i64.const 0 i64.store offset=32
    local.get $src i32.const 0 call $http-sync)
  (func (export "shiki_Http.post") (param $src i32) (param i32) (result i32)
    local.get $src i32.const 16 i32.add local.get $src i32.const 8 i32.add i32.const 24 memory.copy
    local.get $src i32.const 2 call $http-sync)
  (func (export "shiki_Http.request") (param $src i32) (param i32) (result i32)
    local.get $src i32.const 9 call $http-sync)
  (func $http-sync (param $src i32) (param $method i32) (result i32)
    (local $r i32) (local $req i32) (local $body i32) (local $future i32)
    (local $resp i32) (local $dst i32) (local $ok i32) (local $poll i32)
    call $begin local.set $r
    i32.const 1 local.get $src i32.const 0 call $lookup i32.eqz if
      i32.const 5 local.get $src i32.const 0 call $lookup i32.eqz if i32.const 1 return end
    end
    local.get $src i32.load offset=24 local.get $src i32.load offset=28 local.get $r call $fields
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $r i32.load offset=4 call $new-request local.set $req
    block $invalid
      local.get $req local.get $method local.get $src i32.load offset=8 local.get $src i32.load offset=12
      call $set-method br_if $invalid
      local.get $req i32.const 1 i32.const 0 i32.const 0 i32.const 0 call $set-scheme br_if $invalid
      local.get $req i32.const 1 local.get $src i32.load local.get $src i32.load offset=4
      call $set-authority br_if $invalid
      local.get $req i32.const 1 local.get $src i32.load offset=16 local.get $src i32.load offset=20
      call $set-path br_if $invalid
      local.get $req local.get $r call $request-body
      local.get $r i32.load8_u br_if $invalid
      local.get $r i32.load offset=4 local.set $body
      ;; handle owns the request. Start the consumer before producing data.
      local.get $req i32.const 0 i32.const 0 local.get $r call $outgoing
      local.get $r i32.load8_u if
        local.get $body i32.const 0 i32.const 0 local.get $r call $out-finish i32.const 0 return
      end
      local.get $r i32.load offset=8 local.set $future
      local.get $body local.get $src i32.const 32 i32.add local.get $r call $write-body local.set $ok
      local.get $ok i32.eqz if local.get $future call $drop-future i32.const 0 return end
      local.get $future call $subscribe-response local.set $poll
      ;; A wakeup can precede a ready option<result<result<incoming-response,error-code>>>.
      loop $pending
        local.get $poll call $block
        local.get $future local.get $r call $get-response
        local.get $r i32.load8_u i32.eqz br_if $pending
      end
      local.get $poll call $drop-poll
      local.get $future call $drop-future
      local.get $r i32.load8_u offset=8 if i32.const 0 return end
      local.get $r i32.load8_u offset=16 if i32.const 0 return end
      local.get $r i32.load offset=24 local.set $resp
      i32.const 24 call $space local.set $dst
      local.get $dst local.get $resp call $status i64.extend_i32_u i64.store
      local.get $resp call $response-headers local.get $dst i32.const 8 i32.add call $read-headers
      local.get $resp local.get $r call $consume-response
      local.get $resp call $drop-in-response
      local.get $dst i32.const 16 i32.add local.get $r call $read-body i32.eqz if i32.const 0 return end
      local.get $dst i32.const 16 i32.add local.get $dst local.get $method i32.eqz select return
    end
    local.get $req call $drop-out-request i32.const 0)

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
