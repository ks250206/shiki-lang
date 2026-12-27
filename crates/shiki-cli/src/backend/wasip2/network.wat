  ;; ADR 0337. Each call starts a fresh arena with $begin. Its first
  ;; 104 bytes are canonical result storage. Never call $begin again until
  ;; all returned data has been copied out by the GC guest.
  (func $space (param i32) (result i32)
    i32.const 0 i32.const 0 i32.const 8 local.get 0 call $alloc)

  ;; Return true on EOF. Compact the byte lists as they arrive. No other
  ;; data allocated by these reads remains live.
  (func $read-all (param $stream i32) (param $dst i32) (param $r i32) (result i32)
    (local $p i32) (local $n i32)
    global.get $cursor i32.wrap_i64 local.set $p
    local.get $dst local.get $p i32.store
    loop $more
      local.get $stream i64.const 32768 local.get $r call $read
      local.get $r i32.load8_u if
        local.get $dst local.get $n i32.store offset=4
        local.get $r call $stream-error i32.eqz return
      end
      local.get $p local.get $n i32.add
      local.get $r i32.load offset=4 local.get $r i32.load offset=8 memory.copy
      local.get $n local.get $r i32.load offset=8 i32.add local.tee $n
      i32.const 16777216 i32.le_u br_if $more
    end
    i32.const 0)

  ;; ADR 0367. The WASI 0.2 side of an interruptible operation. The guest
  ;; owns the record of each operation and copies it here for one call, so no
  ;; address in this file survives a suspension. Only this file and the two
  ;; after it know what the words of a record mean. The executor sees `token`:
  ;; zero, or something to pass to shiki_io_wait.
  ;;
  ;;    0 token       pollable, a child of the handles below
  ;;    4 phase       0 before the first byte, 1 write, 2 flush, 3 response,
  ;;                  4 read, 5 connect or bind
  ;;    8 kind        1 Http.get, 2 other Http, 3 Tcp, 4 Dns, 5 bind, 6 send, 7 receive
  ;;                  8 connect, 9 write, 10 read, 11 recv, 12 text, 13 exact, 14 chunks
  ;;                  15..22 streamed HTTP (ADR 0463)
  ;;   12 output-stream or resolve-address-stream
  ;;   16 input-stream
  ;;   20 outgoing-body
  ;;   24 incoming-body
  ;;   28 future-incoming-response
  ;;   32 incoming-response
  ;;   36 tcp-socket or udp-socket
  ;;   40 bytes received, DNS port or offset of a policy record
  ;;   44 strict HTTP request and response validation (ADR 0459)
  ;;   48 generation of the UDP binding or TCP stream key (i64)
  ;;
  ;; The rest is an exchange of one call. Bytes to send are at 56 (address)
  ;; and 60 (length, zero after the last one); 64 returns how many were
  ;; taken. 68 and 72 return received bytes. shiki_io_finish gets all of them
  ;; there. A handle is never zero (canonical ABI), so zero means none.
  ;;
  ;; A start or a step returns 0 failed, 1 denied, 2 wait for the token,
  ;; 3 call again, 4 call shiki_io_finish. TCP statuses 5..16
  ;; are terminal errors (wasmgc.stream_errors). Errors own no resources.
  (func $take (param $p i32) (result i32)
    local.get $p i32.load local.get $p i32.const 0 i32.store)
  (func $release (param $s i32)
    (local $h i32)
    local.get $s call $take local.tee $h if
      ;; Begin bodies
      local.get $s i32.load offset=8 i32.const 15 i32.ge_u if local.get $s call $body-unwatch return end
      ;; End bodies
      ;; Begin streams
      local.get $s i32.load offset=8 i32.const 8 i32.ge_u if local.get $s call $unwatch return end
      ;; End streams
      local.get $h call $drop-poll
    end)
  (func $pending (param $s i32) (param $token i32) (result i32)
    local.get $s local.get $token i32.store i32.const 2)
  (func $failed (param $s i32) (result i32)
    local.get $s call $abandon i32.const 0)
  ;; Children before their parents. A body that is dropped and not finished
  ;; aborts its message.
  (func $abandon (param $s i32)
    (local $h i32)
    local.get $s call $release
    ;; Begin bodies
    local.get $s i32.load offset=8 i32.const 15 i32.ge_u if
      local.get $s i64.load offset=48 call $body-current i32.eqz if return end
      local.get $s call $body-save call $body-drop return
    end
    ;; End bodies
    ;; Begin streams
    local.get $s i32.load offset=8 i32.const 8 i32.ge_u if local.get $s call $stream-cancel return end
    ;; End streams
    ;; Begin dns
    local.get $s i32.load offset=8 i32.const 4 i32.eq if
      local.get $s i32.const 12 i32.add call $take local.tee $h if local.get $h call $drop-addresses end
      return
    end
    ;; End dns
    ;; Begin udp
    local.get $s i32.load offset=8 i32.const 5 i32.ge_u if local.get $s call $udp-abandon return end
    ;; End udp
    local.get $s i32.const 12 i32.add call $take local.tee $h if local.get $h call $drop-out end
    local.get $s i32.const 16 i32.add call $take local.tee $h if local.get $h call $drop-in end
    ;; Begin tcp
    local.get $s i32.const 36 i32.add call $take local.tee $h if local.get $h call $drop-tcp end
    ;; End tcp
    ;; Begin body
    local.get $s i32.const 20 i32.add call $take local.tee $h if local.get $h call $drop-out-body end
    local.get $s i32.const 24 i32.add call $take local.tee $h if local.get $h call $drop-in-body end
    local.get $s i32.const 28 i32.add call $take local.tee $h if local.get $h call $drop-future end
    local.get $s i32.const 32 i32.add call $take local.tee $h if local.get $h call $drop-in-response end
    ;; End body
    )
  (func $refused (param $r i32) (result i32)
    i32.const 0 i32.const 5 local.get $r call $stream-error select)
  ;; Send what the stream permits. 3 asks for more bytes, 4 follows the flush
  ;; and 5 says that the host closed the stream and takes no more.
  ;; Without any byte the stream is not looked at: the host may have closed the
  ;; body of a GET already, because its head was the whole message.
  (func $pump-out (param $s i32) (param $r i32) (result i32)
    (local $o i32) (local $n i32)
    local.get $s i32.load offset=12 local.set $o
    block $broken
      local.get $s i32.load offset=4 i32.const 1 i32.le_u if
        local.get $s i32.load offset=60 if
          loop $more
            local.get $s i32.load offset=60 local.get $s i32.load offset=64 i32.sub
            local.tee $n i32.eqz if i32.const 3 return end
            local.get $o local.get $r call $check-write
            local.get $r i32.load8_u br_if $broken
            local.get $r i64.load offset=8 i64.eqz if
              local.get $s local.get $o call $out-subscribe call $pending return
            end
            local.get $r i64.load offset=8 local.get $n i64.extend_i32_u i64.lt_u if
              local.get $r i32.load offset=8 local.set $n
            end
            local.get $o local.get $s i32.load offset=56 local.get $s i32.load offset=64 i32.add
            local.get $n local.get $r call $write-now
            local.get $r i32.load8_u if local.get $r call $refused return end
            local.get $s local.get $s i32.load offset=64 local.get $n i32.add i32.store offset=64
            local.get $s i32.const 1 i32.store offset=4
            br $more
          end
        end
        local.get $s i32.load offset=4 i32.eqz if i32.const 4 return end
        local.get $o local.get $r call $flush
        local.get $r i32.load8_u if local.get $r call $refused return end
        local.get $s i32.const 2 i32.store offset=4
      end
      ;; A stream permits nothing until its flush is over.
      local.get $o local.get $r call $check-write
      local.get $r i32.load8_u br_if $broken
      local.get $r i64.load offset=8 i64.eqz if
        local.get $s local.get $o call $out-subscribe call $pending return
      end
      i32.const 4 return
    end
    ;; result<u64, stream-error> has its payload at 8.
    local.get $r i32.const 4 i32.add call $refused)
  ;; The same where a closed stream is a failure.
  (func $pump-whole (param $s i32) (param $r i32) (result i32)
    (local $status i32)
    i32.const 0 local.get $s local.get $r call $pump-out local.tee $status
    local.get $status i32.const 5 i32.eq select)
  ;; 3 returns bytes and 4 is the end of the stream.
  (func $pump-in (param $s i32) (param $r i32) (result i32)
    (local $i i32) (local $n i32)
    local.get $s i32.load offset=16 local.tee $i i64.const 32768 local.get $r call $read-now
    local.get $r i32.load8_u if i32.const 0 i32.const 4 local.get $r call $stream-error select return end
    local.get $r i32.load offset=8 local.tee $n i32.eqz if
      local.get $s local.get $i call $in-subscribe call $pending return
    end
    local.get $n i32.const 16777216 local.get $s i32.load offset=40 i32.sub i32.gt_u if i32.const 0 return end
    local.get $s local.get $r i64.load offset=4 i64.store offset=68
    local.get $s local.get $s i32.load offset=40 local.get $n i32.add i32.store offset=40
    i32.const 3)

  (func (export "shiki_io_step") (param $s i32) (param i32) (result i32)
    (local $r i32) (local $kind i32)
    local.get $s call $release
    call $begin local.set $r
    local.get $s i32.load offset=8 local.set $kind
    ;; Begin bodies
    local.get $kind i32.const 15 i32.ge_u if local.get $s local.get $r call $body-step return end
    ;; End bodies
    ;; Begin http
    local.get $kind i32.const 2 i32.le_u if local.get $s local.get $r call $http-step return end
    ;; End http
    ;; Begin tcp
    local.get $kind i32.const 3 i32.eq if local.get $s local.get $r call $tcp-step return end
    ;; End tcp
    ;; Begin dns
    local.get $kind i32.const 4 i32.eq if local.get $s local.get $r call $dns-step return end
    ;; End dns
    ;; Begin streams
    local.get $s i32.load offset=8 i32.const 8 i32.ge_u if local.get $s local.get $r call $stream-step return end
    ;; End streams
    ;; Begin udp
    local.get $kind i32.const 5 i32.ge_u if local.get $s local.get $r call $udp-step return end
    ;; End udp
    unreachable)
  ;; The address of the outcome, or 0 or 1 like a step. Nothing is held after it.
  (func (export "shiki_io_finish") (param $s i32) (param i32) (result i32)
    (local $r i32) (local $kind i32)
    call $begin local.set $r
    local.get $s i32.load offset=8 local.set $kind
    ;; Begin bodies
    local.get $kind i32.const 15 i32.ge_u if local.get $s local.get $r call $body-result return end
    ;; End bodies
    ;; Begin http
    local.get $kind i32.const 2 i32.le_u if local.get $s call $http-finish return end
    ;; End http
    ;; Begin dns
    local.get $kind i32.const 4 i32.eq if local.get $s call $dns-finish return end
    ;; End dns
    ;; Begin streams
    local.get $s i32.load offset=8 i32.const 8 i32.ge_u if local.get $s local.get $r call $stream-finish return end
    ;; End streams
    ;; Begin udp
    local.get $kind i32.const 5 i32.ge_u if local.get $s local.get $r call $udp-finished return end
    ;; End udp
    local.get $r local.get $s i64.load offset=68 i64.store local.get $r)
  ;; Give up the token, or the whole operation.
  (func (export "shiki_io_release") (param i32 i32) (result i32)
    local.get 0 call $release i32.const 0)
  (func (export "shiki_io_cancel") (param i32 i32) (result i32)
    local.get 0 call $abandon i32.const 0)
  (func (export "shiki_io_now") (result i64) call $monotonic)
  ;; Wait for one of the tokens or for `$limit` nanoseconds, when it is not
  ;; negative. Each token is replaced by 1 when it is ready and by 0 otherwise.
  (func (export "shiki_io_wait") (param $p i32) (param $n i32) (param $limit i64) (result i32)
    (local $r i32) (local $list i32) (local $timer i32) (local $all i32) (local $i i32)
    (local $deadline i32) (local $shorter i64)
    local.get $limit local.set $shorter
    ;; Begin streams
    local.get $p local.get $n local.get $shorter call $stream-limit local.set $shorter
    ;; End streams
    ;; Begin bodies
    local.get $p local.get $n local.get $shorter call $body-deadline local.set $shorter
    ;; End bodies
    local.get $shorter local.get $limit i64.ne local.set $deadline
    ;; -2 means overdue, even on a nonblocking turn with a zero limit.
    ;; Wake all waiters to recheck their deadlines without entering poll.
    local.get $shorter i64.const -2 i64.eq if
      local.get $p i32.const 1 local.get $n i32.const 4 i32.mul memory.fill
      i32.const 0 return
    end
    local.get $shorter local.set $limit
    call $begin local.set $r
    local.get $n i32.const 1 i32.add i32.const 4 i32.mul call $space local.tee $list
    local.get $p local.get $n i32.const 4 i32.mul memory.copy
    local.get $p i32.const 0 local.get $n i32.const 4 i32.mul memory.fill
    local.get $n local.set $all
    local.get $limit i64.const 0 i64.ge_s if
      local.get $list local.get $n i32.const 4 i32.mul i32.add
      local.get $limit call $after local.tee $timer i32.store
      local.get $all i32.const 1 i32.add local.set $all
    end
    local.get $list local.get $all local.get $r call $poll
    local.get $timer if local.get $timer call $drop-poll end
    local.get $r i32.load local.set $list
    local.get $r i32.load offset=4 local.set $all
    block $done loop $each
      local.get $all i32.eqz br_if $done
      local.get $list i32.load local.tee $i local.get $n i32.lt_u if
        local.get $p local.get $i i32.const 4 i32.mul i32.add i32.const 1 i32.store
      else
        local.get $deadline if local.get $p i32.const 1 local.get $n i32.const 4 i32.mul memory.fill end
      end
      local.get $list i32.const 4 i32.add local.set $list
      local.get $all i32.const 1 i32.sub local.set $all br $each
    end end i32.const 0)

  ;; Policy records are constructed from parsed grants. The returned
  ;; address is a pointer into this operation's arena, never a host handle.
  (func $equal (param $a i32) (param $b i32) (param $n i32) (result i32)
    block $done loop $compare
      local.get $n i32.eqz br_if $done
      local.get $n i32.const 1 i32.sub local.set $n
      local.get $a local.get $n i32.add i32.load8_u
      local.get $b local.get $n i32.add i32.load8_u i32.ne if i32.const 0 return end
      br $compare
    end end i32.const 1)
  ;; $rules is where the last lookup found the first record.
  (global $rules (mut i32) (i32.const 0))
  (func $lookup (param $kind i32) (param $name i32) (param $owner i32) (result i32)
    (local $p i32)
    call $policy local.tee $p global.set $rules
    block $done loop $scan
      local.get $p i32.load i32.eqz br_if $done
      local.get $p i32.load local.get $kind i32.eq
      local.get $p i32.load offset=4 local.get $owner i32.eq i32.and
      local.get $p i32.load offset=8 local.get $name i32.load offset=4 i32.eq i32.and if
        local.get $p i32.const 48 i32.add local.get $name i32.load
        local.get $p i32.load offset=8 call $equal if local.get $p return end
      end
      local.get $p local.get $p i32.load offset=12 i32.add local.set $p br $scan
    end end i32.const 0)

  ;; Keep at most three bytes of an incomplete UTF-8 scalar. A subsequent
  ;; binary read sees them too. A complete prefix is returned immediately.
  (func $text-end (param $p i32) (param $n i32) (result i32)
    (local $i i32) (local $start i32) (local $lead i32) (local $left i32) (local $b i32)
    loop $next
      local.get $i local.get $n i32.eq if local.get $n return end
      local.get $p local.get $i local.tee $start i32.add i32.load8_u local.set $lead
      local.get $i i32.const 1 i32.add local.set $i
      local.get $lead i32.const 128 i32.lt_u br_if $next
      local.get $lead i32.const 194 i32.sub i32.const 50 i32.gt_u if i32.const -1 return end
      i32.const 1 local.get $lead i32.const 224 i32.ge_u i32.add
      local.get $lead i32.const 240 i32.ge_u i32.add local.set $left
      loop $continuation
        local.get $i local.get $n i32.eq if local.get $start return end
        local.get $p local.get $i i32.add i32.load8_u local.tee $b
        i32.const 128 i32.sub i32.const 63 i32.gt_u if i32.const -1 return end
        local.get $lead i32.const 224 i32.eq local.get $b i32.const 160 i32.lt_u i32.and
        local.get $lead i32.const 237 i32.eq local.get $b i32.const 159 i32.gt_u i32.and i32.or
        local.get $lead i32.const 240 i32.eq local.get $b i32.const 144 i32.lt_u i32.and i32.or
        local.get $lead i32.const 244 i32.eq local.get $b i32.const 143 i32.gt_u i32.and i32.or
        if i32.const -1 return end
        i32.const 0 local.set $lead
        local.get $i i32.const 1 i32.add local.set $i
        local.get $left i32.const 1 i32.sub local.tee $left br_if $continuation
      end br $next
    end unreachable)
