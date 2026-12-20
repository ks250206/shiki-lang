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
  (func $write-body (param $body i32) (param $src i32) (param $r i32) (result i32)
    (local $stream i32) (local $ok i32)
    local.get $body local.get $r call $out-stream
    local.get $r i32.load8_u i32.eqz if
      local.get $r i32.load offset=4 local.tee $stream local.get $src local.get $r
      call $write-all local.set $ok
      local.get $stream call $drop-out
    end
    local.get $body i32.const 0 i32.const 0 local.get $r call $out-finish
    local.get $r i32.load8_u i32.eqz local.get $ok i32.and)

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

  ;; Resource ownership stays with this synchronous invocation.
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
    (local $r i32) (local $response i32)
    call $begin local.set $r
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
    local.get $r i32.load offset=4 local.get $src i32.const 16 i32.add local.get $r call $write-body)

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
  (func (export "shiki_Http.get") (param $src i32) (param i32) (result i32)
    local.get $src local.get $src i64.load offset=8 i64.store offset=16
    local.get $src i64.const 0 i64.store offset=24
    local.get $src i64.const 0 i64.store offset=32
    local.get $src i32.const 0 call $http)
  (func (export "shiki_Http.post") (param $src i32) (param i32) (result i32)
    local.get $src i32.const 16 i32.add local.get $src i32.const 8 i32.add i32.const 24 memory.copy
    local.get $src i32.const 2 call $http)
  (func (export "shiki_Http.request") (param $src i32) (param i32) (result i32)
    local.get $src i32.const 9 call $http)
  (func $http (param $src i32) (param $method i32) (result i32)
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
