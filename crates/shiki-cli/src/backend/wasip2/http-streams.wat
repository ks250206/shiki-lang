  ;; ADR 0463. One row per body. Its low byte is 128..159, disjoint from
  ;; TCP. A row with a deadline is leased by one operation. That operation
  ;; carries the same handles in its saved words, never a scratch pointer.
  ;; Modes: reader, upload, response writer, finished upload, reader at EOF.
  (global $body-serial (mut i64) (i64.const 0))
  (global $eof-serial (mut i64) (i64.const 0))
  (global $exchange (mut i64) (i64.const 0))
  ;; #1128. The length of the upload that starts now, plus one. Zero for none,
  ;; as in the row of the body.
  (global $declared (mut i32) (i32.const 0))
  (func $body-index (param i64) (result i32)
    local.get 0 i32.wrap_i64 i32.const 31 i32.and)
  (func $body-current (param $key i64) (result i32)
    local.get $key call $body-index call $b-load-slot
    local.get $key i64.eqz if i32.const 0 return end
    global.get $b-key local.get $key i64.eq)
  (func $body-commit
    global.get $b-key call $body-index call $b-save-slot)
  (func $body-renew (param $i i32) (result i32)
    global.get $body-serial i64.const 0xffffffffffffff i64.eq if i32.const 0 return end
    global.get $body-serial i64.const 1 i64.add global.set $body-serial
    global.get $body-serial i64.const 8 i64.shl
    local.get $i i32.const 128 i32.add i64.extend_i32_u i64.or global.set $b-key
    i32.const 0 global.set $b-count i32.const 0 global.set $b-length i32.const 1 global.set $b-mode
    i64.const 0 global.set $b-by i32.const 1)
  ;; Prefer a free row. Only a full table evicts a reader, in EOF order.
  (func $body-new (result i32)
    (local $i i32) (local $oldest i32) (local $order i64)
    i64.const -1 local.set $order
    block $found
      loop $find
        local.get $i call $b-load-slot
        global.get $b-key i64.eqz br_if $found
        global.get $b-mode i32.const 5 i32.eq global.get $b-eof local.get $order i64.lt_u i32.and if
          global.get $b-eof local.set $order local.get $i local.set $oldest
        end
        local.get $i i32.const 1 i32.add local.tee $i i32.const 32 i32.lt_u br_if $find
      end
      local.get $order i64.const -1 i64.eq if i32.const 0 return end
      local.get $oldest local.tee $i call $b-load-slot
    end
    global.get $body-max global.set $b-limit global.get $body-idle-max global.set $b-idle
    local.get $i call $body-renew)
  (func $body-save (param $s i32)
    local.get $s i32.load global.set $b-token
    local.get $s i32.load offset=12 global.set $b-output
    local.get $s i32.load offset=16 global.set $b-input
    local.get $s i32.load offset=20 global.set $b-outgoing
    local.get $s i32.load offset=24 global.set $b-incoming
    local.get $s i32.load offset=28 global.set $b-future
    local.get $s i32.load offset=32 global.set $b-response
    call $body-commit)
  (func $body-restore (param $s i32)
    local.get $s global.get $b-key i64.store offset=48
    local.get $s global.get $b-output i32.store offset=12
    local.get $s global.get $b-input i32.store offset=16
    local.get $s global.get $b-outgoing i32.store offset=20
    local.get $s global.get $b-incoming i32.store offset=24
    local.get $s global.get $b-future i32.store offset=28
    local.get $s global.get $b-response i32.store offset=32)
  (func $body-unwatch (param $s i32)
    local.get $s i64.load offset=48 call $body-current if
      global.get $b-token call $drop-poll i32.const 0 global.set $b-token call $body-commit
    end)
  ;; Wasmtime's HTTP output is a bounded channel sender. Dropping it
  ;; cancels immediately, even when check-write has no credit (ADR 0463).
  (func $body-drop
    (local $i i32)
    global.get $b-key call $body-index local.set $i
    i64.const 0 global.set $b-key
    global.get $b-token if global.get $b-token call $drop-poll i32.const 0 global.set $b-token end
    global.get $b-output if global.get $b-output call $drop-out i32.const 0 global.set $b-output end
    global.get $b-input if global.get $b-input call $drop-in i32.const 0 global.set $b-input end
    global.get $b-outgoing if global.get $b-outgoing call $drop-out-body i32.const 0 global.set $b-outgoing end
    global.get $b-incoming if global.get $b-incoming call $drop-in-body i32.const 0 global.set $b-incoming end
    global.get $b-response if global.get $b-response call $drop-in-response i32.const 0 global.set $b-response end
    global.get $b-future if global.get $b-future call $drop-future i32.const 0 global.set $b-future end
    local.get $i call $b-save-slot)
  (func $body-cleanup
    (local $i i32)
    loop $each
      local.get $i call $b-load-slot
      global.get $b-key i64.eqz if else call $body-drop end
      local.get $i i32.const 1 i32.add local.tee $i i32.const 32 i32.lt_u br_if $each
    end i64.const 0 global.set $exchange)
  (func (export "shiki_body_cleanup") (param i32 i32) (result i32)
    call $body-cleanup i32.const 0)
  (func (export "shiki_Http.stream_abort") (param $src i32) (param i32) (result i32)
    local.get $src i32.load8_u i32.const 128 i32.lt_u if i32.const 31 return end
    local.get $src i64.load call $body-current if call $body-drop end local.get $src)
  (func $body-close (param $src i32) (param i32) (result i32)
    (local $r i32)
    local.get $src i32.load8_u i32.const 128 i32.lt_u if i32.const 31 return end
    local.get $src i64.load call $body-current i32.eqz if local.get $src return end
    global.get $b-by i64.eqz i32.eqz if i32.const 19 return end
    global.get $b-mode i32.const 4 i32.eq if local.get $src return end
    global.get $b-output if
      call $body-short if call $body-drop i32.const 17 return end
      call $begin local.set $r
      global.get $b-output call $drop-out i32.const 0 global.set $b-output
      global.get $b-outgoing i32.const 0 i32.const 0 local.get $r call $out-finish
      i32.const 0 global.set $b-outgoing
      local.get $r i32.load8_u if call $body-drop i32.const 17 return end
      global.get $b-future if
        i32.const 4 global.set $b-mode call $body-commit local.get $src return
      end
    end
    call $body-drop local.get $src)

  ;; Only tokens in this poll participate, including in a synchronous defer.
  (func $body-deadline (param $p i32) (param $n i32) (param $limit i64) (result i64)
    (local $i i32) (local $j i32) (local $now i64) (local $left i64)
    local.get $limit i64.const -2 i64.eq local.get $n i32.eqz i32.or if local.get $limit return end
    call $monotonic local.set $now
    loop $row
      local.get $i call $b-load-slot
      global.get $b-token if
        i32.const 0 local.set $j
        loop $token
          local.get $p local.get $j i32.add i32.load global.get $b-token i32.eq if
            global.get $b-by local.get $now i64.le_u if i64.const -2 return end
            global.get $b-by local.get $now i64.sub local.tee $left local.get $limit i64.lt_u if local.get $left local.set $limit end
          end
          local.get $j i32.const 4 i32.add local.tee $j local.get $n i32.const 4 i32.mul i32.lt_u br_if $token
        end
      end
      local.get $i i32.const 1 i32.add local.tee $i i32.const 32 i32.lt_u br_if $row
    end local.get $limit)
  (func $body-reset-idle
    call $monotonic global.get $b-idle i64.extend_i32_u i64.const 1000000 i64.mul i64.add global.set $b-by)
  (func $body-options (param $opts i32) (param $s i32) (result i32)
    local.get $opts i64.load global.get $body-max i64.extend_i32_u i64.gt_u if
      local.get $s global.get $body-max i32.store offset=40 i32.const 34 return
    end
    local.get $opts i64.load offset=8 global.get $body-idle-max i64.extend_i32_u i64.gt_u if
      local.get $s global.get $body-idle-max i32.store offset=40 i32.const 35 return
    end
    call $body-new i32.eqz if i32.const 25 return end
    local.get $opts i32.load if local.get $opts i32.load global.set $b-limit end
    local.get $opts i32.load offset=8 if local.get $opts i32.load offset=8 global.set $b-idle end
    local.get $s global.get $b-key i64.store offset=48 i32.const 0)
  ;; Whether an upload has not reached the length it declared.
  (func $body-short (result i32)
    global.get $b-length i32.const 0 i32.ne
    global.get $b-count i32.const 1 i32.add global.get $b-length i32.ne i32.and)
  ;; Add content-length to the fields of the request, which the caller has
  ;; checked. The program cannot name this field itself.
  (func $declare (param $src i32)
    (local $list i32) (local $n i32) (local $p i32) (local $value i32)
    global.get $declared i32.eqz if return end
    global.get $declared i32.const 1 i32.sub local.set $value
    i32.const 0 global.set $declared
    local.get $src i32.load offset=28 i32.const 4 i32.shl local.tee $n
    i32.const 16 i32.add call $space local.tee $list
    local.get $src i32.load offset=24 local.get $n memory.copy
    local.get $src local.get $list i32.store offset=24
    local.get $src local.get $src i32.load offset=28 i32.const 1 i32.add i32.store offset=28
    local.get $list local.get $n i32.add local.set $list
    i32.const 32 call $space local.tee $p i64.const 0x2d746e65746e6f63 i64.store
    local.get $p i64.const 0x6874676e656c i64.store offset=8
    local.get $list local.get $p i32.store
    local.get $list i32.const 14 i32.store offset=4
    local.get $p i32.const 32 i32.add local.tee $p local.set $n
    loop $digit
      local.get $p i32.const 1 i32.sub local.tee $p
      local.get $value i32.const 10 i32.rem_u i32.const 48 i32.add i32.store8
      local.get $value i32.const 10 i32.div_u local.tee $value br_if $digit
    end
    local.get $list local.get $p i32.store offset=8
    local.get $list local.get $n local.get $p i32.sub i32.store offset=12)
  (func (export "shiki_Http.stream_send") (param $src i32) (param $s i32) (result i32)
    (local $status i32)
    local.get $src i32.const 40 i32.add local.get $s call $body-options local.tee $status if local.get $status return end
    local.get $s i32.const 2 i32.store offset=8
    local.get $src local.get $s i32.const 9 i32.const 1 call $http local.tee $status i32.const 3 i32.ne if local.get $status return end
    local.get $s i32.const 15 i32.store offset=8
    call $monotonic global.get $body-head-ns i64.add global.set $b-by
    local.get $s call $body-save i32.const 3)
  (func (export "shiki_Http.stream_start") (param $src i32) (param $s i32) (result i32)
    (local $status i32) (local $method i32) (local $n i32) (local $length i32)
    ;; std.web packs the limit and the length plus one into one integer.
    local.get $src i32.load offset=36 local.tee $length i32.const 0 i32.gt_s if
      local.get $src i32.const 0 i32.store offset=36
    else
      i32.const 0 local.set $length
    end
    local.get $src i32.const 32 i32.add local.get $s call $body-options local.tee $status if local.get $status return end
    local.get $length global.get $b-limit i32.const 1 i32.add i32.gt_u if
      local.get $s global.get $b-limit i32.store offset=40 i32.const 34 return
    end
    local.get $length global.set $b-length
    local.get $src i32.load offset=8 local.tee $method local.get $src i32.load offset=12 local.tee $n
    call $allowed-method i32.eqz if i32.const 32 return end
    local.get $n i32.const 3 i32.eq local.get $method i32.load8_u i32.const 71 i32.eq i32.and if i32.const 23 return end
    local.get $n i32.const 4 i32.eq local.get $method i32.load8_u i32.const 72 i32.eq i32.and if i32.const 24 return end
    local.get $src i64.const 0 i64.store offset=32
    local.get $s i32.const 2 i32.store offset=8
    local.get $length global.set $declared
    local.get $src local.get $s i32.const 9 i32.const 1 call $http local.set $status
    i32.const 0 global.set $declared
    local.get $status i32.const 3 i32.ne if local.get $status return end
    local.get $s i32.const 16 i32.store offset=8
    i32.const 2 global.set $b-mode local.get $s call $body-save i32.const 4)
  (func $body-claim (param $src i32) (param $s i32) (param $kind i32) (result i32)
    local.get $src i32.load8_u i32.const 128 i32.lt_u if i32.const 31 return end
    local.get $src i64.load call $body-current i32.eqz if i32.const 5 return end
    global.get $b-by i64.eqz i32.eqz if i32.const 19 return end
    local.get $s local.get $kind i32.store offset=8
    local.get $s call $body-restore call $body-reset-idle i32.const 0)
  (func (export "shiki_Http.stream_finish") (param $src i32) (param $s i32) (result i32)
    (local $status i32)
    local.get $src local.get $s i32.const 17 call $body-claim local.tee $status if local.get $status return end
    global.get $b-mode i32.const 2 i32.ne global.get $b-mode i32.const 4 i32.ne i32.and if i32.const 22 return end
    global.get $b-output if
      call $body-short if local.get $s call $abandon i32.const 17 return end
      local.get $s call $begin call $end-body i32.eqz if local.get $s call $abandon i32.const 17 return end
    end
    local.get $s i32.const 3 i32.store offset=4
    local.get $s i32.const 1 i32.store offset=44
    call $monotonic global.get $body-head-ns i64.add global.set $b-by
    local.get $s call $body-save i32.const 3)
  (func $body-overflow (param $s i32) (result i32)
    local.get $s global.get $b-limit i32.store offset=40 call $body-drop i32.const 33)
  (func $body-writing (param $src i32) (param $s i32) (param $n i32) (result i32)
    (local $status i32)
    local.get $n i32.const 65536 i32.gt_u if i32.const 12 return end
    local.get $src local.get $s i32.const 19 call $body-claim local.tee $status if local.get $status return end
    global.get $b-mode i32.const 4 i32.eq if i32.const 5 return end
    global.get $b-output i32.eqz if i32.const 20 return end
    global.get $b-count local.get $n i32.add global.set $b-count
    global.get $b-length if
      global.get $b-count global.get $b-length i32.ge_u if
        global.get $b-length i32.const 1 i32.sub global.set $b-limit
      end
    end
    global.get $b-count global.get $b-limit i32.gt_u if local.get $s call $body-overflow return end
    local.get $s i32.const 1 i32.store offset=4
    call $body-commit i32.const 3)

  (func $body-read-step (param $s i32) (param $r i32) (param $kind i32) (result i32)
    (local $n i32) (local $left i32)
    local.get $s i32.load offset=40 local.set $n
    local.get $kind i32.const 18 i32.ne if i32.const 1 local.set $n end
    local.get $n i32.const 32768 i32.gt_u if i32.const 32768 local.set $n end
    global.get $b-limit global.get $b-count i32.sub local.set $left
    local.get $left local.get $n i32.lt_u if local.get $left i32.const 1 local.get $left select local.set $n end
    global.get $b-input local.get $n i64.extend_i32_u local.get $r call $read-now
    local.get $r i32.load8_u if
      local.get $r call $stream-error if call $body-drop i32.const 17 return end
      local.get $s i32.const 16 i32.add call $take call $drop-in
      local.get $s i32.const 24 i32.add call $take call $in-finish call $drop-trailers
      global.get $b-response if local.get $s i32.const 32 i32.add call $take call $drop-in-response end
      global.get $b-future if local.get $s i32.const 28 i32.add call $take call $drop-future end
      ;; A key can reach EOF only once, so this cannot outgrow body-serial.
      global.get $eof-serial i64.const 1 i64.add global.set $eof-serial
      global.get $eof-serial global.set $b-eof
      i32.const 5 global.set $b-mode i32.const 4 return
    end
    local.get $r i32.load offset=8 local.tee $n i32.eqz if
      local.get $s global.get $b-input call $in-subscribe call $pending return
    end
    local.get $left i32.eqz if local.get $s call $body-overflow return end
    global.get $b-count local.get $n i32.add global.set $b-count
    local.get $s local.get $r i64.load offset=4 i64.store offset=68
    local.get $kind i32.const 18 i32.eq if i32.const 4 return end
    local.get $r i32.load offset=4 i32.load8_u local.get $s i32.load offset=36 i32.eq if i32.const 4 return end
    local.get $s local.get $s i32.load offset=40 i32.const 1 i32.sub local.tee $left i32.store offset=40
    local.get $left i32.eqz if
      local.get $s local.get $s i32.load offset=44 i32.store offset=40
      call $body-drop local.get $kind i32.const 15 i32.add return
    end
    call $body-reset-idle i32.const 3)

  (func $body-step (param $s i32) (param $r i32) (result i32)
    (local $kind i32) (local $status i32)
    local.get $s i64.load offset=48 call $body-current i32.eqz if i32.const 5 return end
    local.get $s i32.load offset=8 local.set $kind
    call $monotonic global.get $b-by i64.ge_u if
      call $body-drop i32.const 30 i32.const 18 local.get $kind i32.const 18 i32.lt_u select return
    end
    local.get $kind i32.const 18 i32.lt_u if
      local.get $s local.get $r call $http-step local.tee $status i32.eqz if i32.const 17 return end
    else
      local.get $kind i32.const 19 i32.eq if
        local.get $s local.get $r call $pump-out local.tee $status i32.const 5 i32.eq if
          ;; HTTP/1.1 lets go of a body whose declared length it has. When
          ;; every byte was taken, that is no failure.
          global.get $b-length i32.const 0 i32.ne call $body-short i32.eqz i32.and
          local.get $s i32.load offset=60 local.get $s i32.load offset=64 i32.eq i32.and if
            i32.const 4 local.set $status
          end
        end
        local.get $status i32.const 5 i32.eq if
          ;; Keep an early response available to finish_upload.
          global.get $b-future if
            local.get $s i32.const 12 i32.add call $take call $drop-out
            local.get $s i32.const 20 i32.add call $take call $drop-out-body
            i32.const 4 global.set $b-mode i64.const 0 global.set $b-by
            local.get $s call $body-save i32.const 17 return
          end
          i32.const 0 local.set $status
        end
        local.get $status i32.eqz if call $body-drop i32.const 17 return end
        local.get $s i32.load offset=64 if call $body-reset-idle end
      else
        local.get $s local.get $r local.get $kind call $body-read-step local.tee $status i32.const 4 i32.gt_u if local.get $status return end
      end
    end
    local.get $status i32.const 4 i32.eq if i64.const 0 global.set $b-by end
    local.get $s call $body-save local.get $status)
  (func $body-result (param $s i32) (param $r i32) (result i32)
    (local $kind i32) (local $dst i32)
    local.get $s i64.load offset=48 call $body-current i32.eqz if i32.const 5 return end
    local.get $s i32.load offset=8 local.set $kind
    local.get $kind i32.const 16 i32.eq local.get $kind i32.const 20 i32.eq i32.or if
      local.get $r global.get $b-key i64.store local.get $r return
    end
    local.get $kind i32.const 18 i32.lt_u if
      local.get $s call $http-finish local.set $dst
      local.get $dst i32.eqz if call $body-drop i32.const 17 return end
      ;; The reader gets a new generation. An old writer alias cannot
      ;; close the response, even though both have occupied the same row.
      global.get $b-key call $body-index call $body-renew i32.eqz if call $body-drop i32.const 25 return end
      call $body-commit local.get $dst global.get $b-key i64.store offset=16 local.get $dst return
    end
    local.get $r local.get $s i64.load offset=68 i64.store
    local.get $kind i32.const 22 i32.eq if
      local.get $s local.get $r global.get $receive-limit call $finish-line local.tee $dst if
        call $body-drop local.get $dst return
      end
    end local.get $r)

  ;; The proxy receives exchange, method, path, fields, reader, remote_addr
  ;; and optional scheme/authority. The host supplies no peer address.
  (func (export "shiki_incoming_stream") (param $random-flag i32) (param $clock-flag i32) (result i32)
    (local $r i32) (local $dst i32)
    local.get $random-flag global.get $proxy-random i32.store
    local.get $clock-flag global.get $proxy-clock i32.store
    call $begin local.set $r
    i32.const 64 call $space local.set $dst
    global.get $request local.get $r call $method
    local.get $dst i32.const 8 i32.add local.get $r call $method-text
    global.get $request local.get $r call $path
    local.get $dst i32.const 16 i32.add local.get $r call $optional
    global.get $request call $headers local.get $dst i32.const 24 i32.add call $read-headers
    global.get $request local.get $r call $scheme
    local.get $dst i32.const 48 i32.add local.get $r call $scheme-text
    global.get $request local.get $r call $authority
    local.get $dst i32.const 56 i32.add local.get $r call $optional
    global.get $request local.get $r call $consume
    global.get $request call $drop-request
    local.get $r i32.load8_u if i32.const 0 return end
    call $body-new i32.eqz if local.get $r i32.load offset=4 call $drop-in-body i32.const 0 return end
    local.get $r i32.load offset=4 global.set $b-incoming
    global.get $b-incoming local.get $r call $in-stream
    local.get $r i32.load8_u if call $body-drop i32.const 0 return end
    local.get $r i32.load offset=4 global.set $b-input
    call $body-commit global.get $b-key global.set $exchange
    local.get $dst global.get $exchange i64.store
    local.get $dst global.get $b-key i64.store offset=32
    local.get $dst i64.const 0 i64.store offset=40 local.get $dst)
  (func (export "shiki_Http.stream_respond") (param $src i32) (param $s i32) (result i32)
    (local $r i32) (local $status i32)
    global.get $exchange i64.eqz local.get $src i64.load global.get $exchange i64.ne i32.or if i32.const 5 return end
    local.get $src i32.const 24 i32.add local.get $s call $body-options local.tee $status if local.get $status return end
    local.get $src i32.load offset=16 local.get $src i32.load offset=20 i32.const 1 call $valid-fields i32.eqz if i32.const 0 return end
    call $begin local.set $r
    local.get $src i32.const 8 i32.add local.get $r call $publish global.set $b-outgoing
    global.get $b-outgoing i32.eqz if i32.const 0 return end
    global.get $b-outgoing local.get $r call $out-stream
    local.get $r i32.load8_u if call $body-drop i32.const 17 return end
    local.get $r i32.load offset=4 global.set $b-output
    i32.const 3 global.set $b-mode call $body-commit
    local.get $s i32.const 20 i32.store offset=8 local.get $s call $body-restore i32.const 4)
