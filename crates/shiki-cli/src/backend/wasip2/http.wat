  (func $read-headers (param $h i32) (param $dst i32)
    local.get $h local.get $dst call $entries
    local.get $h call $drop-fields)
  (func $read-body (param $dst i32) (param $r i32) (result i32)
    (local $body i32) (local $stream i32) (local $ok i32)
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $r i32.load offset=4 local.tee $body local.get $r call $in-stream
    local.get $r i32.load8_u i32.eqz if
      local.get $r i32.load offset=4 local.tee $stream local.get $dst local.get $r
      call $read-all local.set $ok
      local.get $stream call $drop-in
    end
    local.get $body call $in-finish call $drop-trailers local.get $ok)
  ;; The handler has returned, so nothing else can run while the response is
  ;; written. A body that fails is dropped, which aborts the response.
  (func $write-body (param $body i32) (param $src i32) (param $r i32) (result i32)
    (local $s i32) (local $status i32)
    i32.const 80 call $space local.tee $s i32.const 0 i32.const 80 memory.fill
    local.get $s i32.const 1 i32.store offset=8
    local.get $s local.get $body i32.store offset=20
    local.get $body local.get $r call $out-stream
    local.get $r i32.load8_u if local.get $s call $failed return end
    local.get $s local.get $r i32.load offset=4 i32.store offset=12
    local.get $s local.get $src i64.load i64.store offset=56
    loop $more
      local.get $s local.get $r call $pump-whole local.tee $status i32.eqz if local.get $s call $failed return end
      local.get $status i32.const 2 i32.eq if
        local.get $s i32.load call $block local.get $s call $release br $more
      end
      local.get $status i32.const 3 i32.eq if
        local.get $s i64.const 0 i64.store offset=60 br $more
      end
    end
    local.get $s local.get $r call $end-body)
  ;; Finish the outgoing body whose bytes have all been flushed.
  (func $end-body (param $s i32) (param $r i32) (result i32)
    local.get $s i32.const 12 i32.add call $take call $drop-out
    local.get $s i32.const 20 i32.add call $take i32.const 0 i32.const 0 local.get $r call $out-finish
    local.get $r i32.load8_u i32.eqz)

  ;; Translate method and scheme variants to UTF-8, preserving other(s).
  (func $literal (param $dst i32) (param $word i64) (param $len i32)
    (local $p i32)
    local.get $dst i32.const 8 call $space local.tee $p i32.store
    local.get $p local.get $word i64.store
    local.get $dst local.get $len i32.store offset=4)
  (func $method-text (param $dst i32) (param $r i32)
    local.get $r i32.load8_u i32.const 0 i32.eq if
      local.get $dst i64.const 0x544547 i32.const 3 call $literal return ;; GET
    end
    local.get $r i32.load8_u i32.const 1 i32.eq if
      local.get $dst i64.const 0x44414548 i32.const 4 call $literal return ;; HEAD
    end
    local.get $r i32.load8_u i32.const 2 i32.eq if
      local.get $dst i64.const 0x54534f50 i32.const 4 call $literal return ;; POST
    end
    local.get $r i32.load8_u i32.const 3 i32.eq if
      local.get $dst i64.const 0x545550 i32.const 3 call $literal return ;; PUT
    end
    local.get $r i32.load8_u i32.const 4 i32.eq if
      local.get $dst i64.const 0x4554454c4544 i32.const 6 call $literal return ;; DELETE
    end
    local.get $r i32.load8_u i32.const 5 i32.eq if
      local.get $dst i64.const 0x5443454e4e4f43 i32.const 7 call $literal return ;; CONNECT
    end
    local.get $r i32.load8_u i32.const 6 i32.eq if
      local.get $dst i64.const 0x534e4f4954504f i32.const 7 call $literal return ;; OPTIONS
    end
    local.get $r i32.load8_u i32.const 7 i32.eq if
      local.get $dst i64.const 0x4543415254 i32.const 5 call $literal return ;; TRACE
    end
    local.get $r i32.load8_u i32.const 8 i32.eq if
      local.get $dst i64.const 0x4843544150 i32.const 5 call $literal return ;; PATCH
    end
    local.get $dst local.get $r i64.load offset=4 i64.store)
  (func $optional (param $dst i32) (param $r i32)
    local.get $dst local.get $r i32.load8_u if (result i64)
      local.get $r i64.load offset=4
    else i64.const 0 end i64.store)
  (func $scheme-text (param $dst i32) (param $r i32)
    local.get $r i32.load8_u i32.eqz if local.get $dst i64.const 0 i64.store return end
    local.get $r i32.load8_u offset=4 i32.const 2 i32.eq if
      local.get $dst local.get $r i64.load offset=8 i64.store return
    end
    local.get $dst i64.const 0x7370747468
    local.get $r i32.load8_u offset=4 i32.const 4 i32.add call $literal)

  ;; response-outparam.set consumes $outparam, and $sent guards it.
  (global $request (mut i32) (i32.const 0))
  (global $outparam (mut i32) (i32.const 0))
  (global $sent (mut i32) (i32.const 0))
  (func (export "shiki_incoming") (param $random-flag i32) (param $clock-flag i32) (result i32)
    (local $r i32) (local $dst i32)
    local.get $random-flag global.get $proxy-random i32.store
    local.get $clock-flag global.get $proxy-clock i32.store
    call $begin local.set $r
    i32.const 48 call $space local.set $dst
    global.get $request local.get $r call $method
    local.get $dst local.get $r call $method-text
    global.get $request local.get $r call $path
    local.get $dst i32.const 8 i32.add local.get $r call $optional
    global.get $request local.get $r call $scheme
    local.get $dst i32.const 32 i32.add local.get $r call $scheme-text
    global.get $request local.get $r call $authority
    local.get $dst i32.const 40 i32.add local.get $r call $optional
    global.get $request call $headers local.get $dst i32.const 16 i32.add call $read-headers
    global.get $request local.get $r call $consume
    global.get $request call $drop-request
    local.get $dst i32.const 24 i32.add local.get $r call $read-body
    if (result i32) local.get $dst else i32.const 0 end)

  (func $respond (export "shiki_respond") (param $src i32) (param i32) (result i32)
    (local $r i32) (local $body i32)
    call $begin local.set $r
    local.get $src local.get $r call $publish local.tee $body i32.eqz if i32.const 0 return end
    local.get $body local.get $src i32.const 16 i32.add local.get $r call $write-body)
  (func $publish (param $src i32) (param $r i32) (result i32)
    (local $response i32)
    global.get $sent if i32.const 0 return end
    local.get $src i64.load i64.const 100 i64.sub i64.const 899 i64.gt_u if i32.const 0 return end
    local.get $src i32.load offset=8 local.get $src i32.load offset=12 local.get $r call $fields
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $r i32.load offset=4 call $response local.set $response
    local.get $response local.get $src i32.load call $set-status if
      local.get $response call $drop-response i32.const 0 return
    end
    local.get $response local.get $r call $response-body
    local.get $r i32.load8_u if local.get $response call $drop-response i32.const 0 return end
    ;; Publish before writing. Otherwise a multi-chunk body can deadlock
    ;; waiting for a consumer that has yet to receive its response.
    global.get $outparam i32.const 0 local.get $response i32.const 0 i64.const 0
    i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $set-response
    i32.const 1 global.set $sent
    local.get $r i32.load offset=4)

  (func $proxy-exit (param i32) unreachable)
  (func $empty-env (param i32 i32) (result i32)
    local.get 0 i32.const 0 i32.store local.get 1 i32.const 0 i32.store i32.const 0)
  (func $handle (param i32 i32)
    local.get 0 global.set $request local.get 1 global.set $outparam
    i32.const 0 global.set $sent
    call $start
    ;; Release request-scoped sockets
    global.get $sent i32.eqz if
      i32.const 128 i64.const 500 i64.store
      i32.const 136 i64.const 0 i64.store
      i32.const 144 i64.const 0 i64.store
      i32.const 128 i32.const 0 call $respond drop
    end)

  ;; All client calls share the five-slot Http.request representation.
  (func (export "shiki_Http.get") (param $src i32) (param $s i32) (result i32)
    local.get $src local.get $src i64.load offset=8 i64.store offset=16
    local.get $src i64.const 0 i64.store offset=24
    local.get $s i32.const 1 i32.store offset=8
    local.get $src local.get $s i32.const 0 i32.const 0 call $http)
  (func (export "shiki_Http.post") (param $src i32) (param $s i32) (result i32)
    local.get $src local.get $src i32.load offset=28 i32.store offset=36
    local.get $src i32.const 16 i32.add local.get $src i32.const 8 i32.add i32.const 16 memory.copy
    local.get $s i32.const 2 i32.store offset=8
    local.get $src local.get $s i32.const 2 i32.const 0 call $http)
  (func (export "shiki_Http.request") (param $src i32) (param $s i32) (result i32)
    local.get $s i32.const 2 i32.store offset=8
    local.get $src local.get $s i32.const 9 i32.const 0 call $http)
  (func $http (param $src i32) (param $s i32) (param $method i32) (param $mode i32) (result i32)
    (local $r i32) (local $req i32) (local $grant i32) (local $tls i32) (local $end i32)
    call $begin local.set $r
    local.get $src local.get $mode call $destination local.tee $grant i32.const 1 i32.le_u if local.get $grant return end
    local.get $grant i32.load i32.const 6 i32.eq local.set $tls
    local.get $mode i32.const 1 i32.eq if
      local.get $src local.get $grant i32.const 48 i32.add i32.store
      local.get $src local.get $grant i32.load offset=8 i32.store offset=4
    end
    local.get $tls local.get $mode i32.or if
      local.get $s i32.const 1 i32.store offset=44
      local.get $method i32.const 9 i32.eq if
        local.get $src i32.load offset=8 local.get $src i32.load offset=12 call $allowed-method i32.eqz if i32.const 0 return end
      end
      local.get $src i32.load offset=16 local.get $src i32.load offset=20 call $valid-target i32.eqz if i32.const 0 return end
      local.get $src i32.load offset=24 local.get $src i32.load offset=28 i32.const 1 call $valid-fields i32.eqz if i32.const 0 return end
      local.get $method if
        local.get $src i32.load offset=36 i32.const 16777216 i32.gt_u if i32.const 0 return end
      end
      ;; Only shorten the wire authority after the complete key matched.
      local.get $src i32.load local.get $src i32.load offset=4 i32.add local.set $end
      local.get $tls if
        local.get $end i32.const 4 i32.sub i32.load i32.const 0x3334343a i32.eq if
          local.get $src local.get $src i32.load offset=4 i32.const 4 i32.sub i32.store offset=4
        end
      else
        local.get $mode i32.const 2 i32.eq if
          local.get $end i32.const 4 i32.sub i32.load i32.const 8 i32.shr_u i32.const 0x30383a i32.eq if
            local.get $src local.get $src i32.load offset=4 i32.const 3 i32.sub i32.store offset=4
          end
        end
      end
    end
    ;; Begin bodies
    local.get $src call $declare
    ;; End bodies
    local.get $src i32.load offset=24 local.get $src i32.load offset=28 local.get $r call $fields
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $r i32.load offset=4 call $new-request local.set $req
    block $invalid
      local.get $req local.get $method local.get $src i32.load offset=8 local.get $src i32.load offset=12
      call $set-method br_if $invalid
      local.get $req i32.const 1 local.get $tls i32.const 0 i32.const 0 call $set-scheme br_if $invalid
      local.get $req i32.const 1 local.get $src i32.load local.get $src i32.load offset=4
      call $set-authority br_if $invalid
      local.get $req i32.const 1 local.get $src i32.load offset=16 local.get $src i32.load offset=20
      call $set-path br_if $invalid
      local.get $req local.get $r call $request-body
      local.get $r i32.load8_u br_if $invalid
      local.get $s local.get $r i32.load offset=4 i32.store offset=20
      ;; handle owns the request. Start the consumer before producing data.
      local.get $req i32.const 0 i32.const 0 local.get $r call $outgoing
      local.get $r i32.load8_u if local.get $s call $failed return end
      local.get $s local.get $r i32.load offset=8 i32.store offset=28
      local.get $s i32.load offset=20 local.get $r call $out-stream
      local.get $r i32.load8_u if local.get $s call $failed return end
      local.get $s local.get $r i32.load offset=4 i32.store offset=12
      local.get $s i32.const 0 i32.store offset=4
      i32.const 3 return
    end
    local.get $req call $drop-out-request i32.const 0)
  (func $http-step (param $s i32) (param $r i32) (result i32)
    (local $status i32) (local $h i32)
    local.get $s i32.load offset=4 i32.const 2 i32.le_u if
      local.get $s local.get $r call $pump-out local.tee $status i32.eqz if local.get $s call $failed return end
      local.get $status i32.const 5 i32.eq if
        ;; The peer may answer before it has read everything, or the connection
        ;; is gone. The response tells which.
        local.get $s i32.const 12 i32.add call $take call $drop-out
        local.get $s i32.const 20 i32.add call $take call $drop-out-body
      else
        local.get $status i32.const 4 i32.ne if local.get $status return end
        local.get $s local.get $r call $end-body i32.eqz if local.get $s call $failed return end
      end
      local.get $s i32.const 3 i32.store offset=4
    end
    local.get $s i32.load offset=4 i32.const 3 i32.eq if
      local.get $s i32.load offset=28 local.tee $h local.get $r call $get-response
      ;; option<result<result<incoming-response, error-code>>>
      local.get $r i32.load8_u i32.eqz if
        local.get $s local.get $h call $subscribe-response call $pending return
      end
      local.get $r i32.load8_u offset=8 if local.get $s call $failed return end
      local.get $r i32.load8_u offset=16 if local.get $s call $failed return end
      local.get $s local.get $r i32.load offset=24 local.tee $h i32.store offset=32
      local.get $s i32.load offset=8 i32.const 15 i32.lt_u if
        local.get $s i32.const 28 i32.add call $take call $drop-future
      end
      local.get $h local.get $r call $consume-response
      local.get $r i32.load8_u if local.get $s call $failed return end
      local.get $s local.get $r i32.load offset=4 local.tee $h i32.store offset=24
      local.get $h local.get $r call $in-stream
      local.get $r i32.load8_u if local.get $s call $failed return end
      local.get $s local.get $r i32.load offset=4 i32.store offset=16
      local.get $s i32.const 4 i32.store offset=4
      ;; ADR 0463. Return the head before consuming even one byte.
      local.get $s i32.load offset=8 i32.const 15 i32.ge_u if i32.const 4 return end
    end
    local.get $s local.get $r call $pump-in local.tee $status i32.eqz if local.get $s call $failed return end
    local.get $status i32.const 4 i32.eq if
      local.get $s i32.const 16 i32.add call $take call $drop-in
      local.get $s i32.const 24 i32.add call $take call $in-finish call $drop-trailers
    end
    local.get $status)
  (func $http-finish (param $s i32) (result i32)
    (local $dst i32) (local $resp i32)
    i32.const 24 call $space local.tee $dst
    local.get $s i32.const 32 i32.add call $take local.tee $resp call $status i64.extend_i32_u i64.store
    local.get $resp call $response-headers local.get $dst i32.const 8 i32.add call $read-headers
    ;; A streamed body keeps its response and future until EOF or abort.
    local.get $s i32.load offset=8 i32.const 15 i32.lt_u if local.get $resp call $drop-in-response end
    local.get $s i32.load offset=44 if
      local.get $dst i32.load offset=8 local.get $dst i32.load offset=12 i32.const 0 call $valid-fields i32.eqz if i32.const 0 return end
    end
    local.get $dst local.get $s i64.load offset=68 i64.store offset=16
    local.get $dst i32.const 16 i32.add local.get $dst local.get $s i32.load offset=8 i32.const 1 i32.eq select)
