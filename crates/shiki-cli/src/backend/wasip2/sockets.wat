  ;; wasi:sockets/network.ip-socket-address joins IPv4 and IPv6 at
  ;; twelve flat slots. Port and address always come from the same grant.
  (func $connect (param $s i32) (param $net i32) (param $a i32) (param $r i32)
    local.get $s local.get $net
    local.get $a call $address
    local.get $r call $tcp-connect)
  (func $bind (param $s i32) (param $net i32) (param $a i32) (param $r i32)
    local.get $s local.get $net
    local.get $a call $address
    local.get $r call $udp-bind)
  (func $address (param $a i32) (result i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)
    local.get $a i32.load offset=16
    local.get $a i32.load offset=20
    local.get $a i32.load offset=16 if (result i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)
      i32.const 0
      local.get $a i32.load16_u offset=24 local.get $a i32.load16_u offset=26
      local.get $a i32.load16_u offset=28 local.get $a i32.load16_u offset=30
      local.get $a i32.load16_u offset=32 local.get $a i32.load16_u offset=34
      local.get $a i32.load16_u offset=36 local.get $a i32.load16_u offset=38
      local.get $a i32.load offset=40
    else
      local.get $a i32.load8_u offset=24 local.get $a i32.load8_u offset=25
      local.get $a i32.load8_u offset=26 local.get $a i32.load8_u offset=27
      i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0
    end)
  (func $would-block (param $r i32) (result i32)
    local.get $r i32.load8_u
    local.get $r i32.load8_u offset=1 i32.const 8 i32.eq i32.and)

  (func (export "shiki_Tcp.exchange") (param $src i32) (param $s i32) (result i32)
    (local $r i32) (local $a i32) (local $socket i32) (local $net i32)
    local.get $s i32.const 3 i32.store offset=8
    call $begin local.set $r
    i32.const 1 local.get $src i32.const 0 call $lookup local.tee $a i32.eqz if i32.const 1 return end
    local.get $src i32.load offset=12 i32.const 65536 i32.gt_u if i32.const 0 return end
    local.get $a i32.load offset=16 local.get $r call $tcp-new
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $s local.get $r i32.load offset=4 local.tee $socket i32.store offset=36
    local.get $socket call $network local.tee $net local.get $a local.get $r call $connect
    local.get $net call $drop-network
    local.get $r i32.load8_u if local.get $s call $failed return end
    local.get $s i32.const 5 i32.store offset=4
    i32.const 3)
  (func $tcp-step (param $s i32) (param $r i32) (result i32)
    (local $status i32) (local $socket i32)
    local.get $s i32.load offset=36 local.set $socket
    local.get $s i32.load offset=4 i32.const 5 i32.eq if
      local.get $socket local.get $r call $tcp-finish
      local.get $r i32.load8_u if
        local.get $r i32.load8_u offset=4 i32.const 8 i32.ne if local.get $s call $failed return end
        local.get $s local.get $socket call $tcp-subscribe call $pending return
      end
      local.get $s local.get $r i32.load offset=4 i32.store offset=16
      local.get $s local.get $r i32.load offset=8 i32.store offset=12
      local.get $s i32.const 0 i32.store offset=4
    end
    local.get $s i32.load offset=4 i32.const 2 i32.le_u if
      local.get $s local.get $r call $pump-whole local.tee $status i32.eqz if local.get $s call $failed return end
      local.get $status i32.const 4 i32.ne if local.get $status return end
      local.get $s i32.const 12 i32.add call $take call $drop-out
      local.get $socket i32.const 1 local.get $r call $shutdown
      local.get $r i32.load8_u if local.get $s call $failed return end
      local.get $s i32.const 4 i32.store offset=4
    end
    local.get $s local.get $r call $pump-in local.tee $status i32.eqz if local.get $s call $failed return end
    local.get $status i32.const 4 i32.eq if local.get $s call $abandon end
    local.get $status)

  ;; Resolve only approved names and ports. Intersect the numeric results
  ;; with network, returning the canonical spelling from the grant.
  (func (export "shiki_Dns.resolve") (param $src i32) (param $s i32) (result i32)
    (local $r i32) (local $net i32) (local $p i32) (local $port i32)
    local.get $s i32.const 4 i32.store offset=8
    call $begin local.set $r
    i32.const 2 local.get $src i32.const 0 call $lookup i32.eqz if i32.const 1 return end
    local.get $src i64.load offset=8 i64.const 65535 i64.gt_u if i32.const 1 return end
    local.get $s local.get $src i32.load offset=8 local.tee $port i32.store offset=40
    call $policy local.set $p
    ;; Without an address for this port there is nothing to ask for.
    loop $find
      local.get $p i32.load i32.eqz if i32.const 1 return end
      local.get $p i32.load i32.const 1 i32.eq
      local.get $p i32.load offset=20 local.get $port i32.eq i32.and i32.eqz if
        local.get $p local.get $p i32.load offset=12 i32.add local.set $p br $find
      end
    end
    call $network local.tee $net local.get $src i32.load local.get $src i32.load offset=4
    local.get $r call $resolve
    local.get $net call $drop-network
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $s local.get $r i32.load offset=4 i32.store offset=12
    i32.const 3)
  ;; Each received entry is the family and the address, in 20 bytes.
  (func $dns-step (param $s i32) (param $r i32) (result i32)
    (local $h i32)
    local.get $s i32.load offset=12 local.tee $h local.get $r call $next-address
    local.get $r i32.load8_u if
      local.get $r i32.load8_u offset=2 i32.const 8 i32.ne if local.get $s call $failed return end
      local.get $s local.get $h call $subscribe-address call $pending return
    end
    local.get $r i32.load8_u offset=2 i32.eqz if local.get $s call $abandon i32.const 4 return end
    local.get $s local.get $r i32.const 4 i32.add i32.store offset=68
    local.get $s i32.const 20 i32.store offset=72
    i32.const 3)
  (func $dns-finish (param $s i32) (result i32)
    (local $rules i32) (local $p i32) (local $dst i32) (local $list i32) (local $slot i32)
    (local $q i32) (local $end i32)
    call $policy local.set $rules
    local.get $s i32.load offset=68 local.tee $q local.get $s i32.load offset=72 i32.add local.set $end
    i32.const 8 call $space local.set $dst
    local.get $s i32.load offset=72 call $space local.tee $list local.set $slot
    block $done loop $next
      local.get $q local.get $end i32.ge_u br_if $done
      local.get $rules local.set $p
      block $matched loop $match
        local.get $p i32.load i32.eqz br_if $matched
        local.get $p i32.load i32.const 1 i32.eq
        local.get $p i32.load offset=20 local.get $s i32.load offset=40 i32.eq i32.and
        local.get $p i32.load offset=16 local.get $q i32.load8_u i32.eq i32.and if
          local.get $p i32.const 24 i32.add local.get $q i32.const 2 i32.add
          i32.const 16 i32.const 4 local.get $p i32.load offset=16 select call $equal if
            local.get $slot local.get $p i32.const 48 i32.add i32.store
            local.get $slot local.get $p i32.load offset=8 i32.store offset=4
            local.get $slot i32.const 8 i32.add local.set $slot
            ;; Mark this entry consumed in the temporary copy.
            local.get $p i32.const -1 i32.store br $matched
          end
        end
        local.get $p local.get $p i32.load offset=12 i32.add local.set $p br $match
      end end
      local.get $q i32.const 20 i32.add local.set $q br $next
    end end
    local.get $slot local.get $list i32.eq if i32.const 1 return end
    local.get $dst local.get $list i32.store
    local.get $dst local.get $slot local.get $list i32.sub i32.const 8 i32.div_u i32.store offset=4
    local.get $dst)

  ;; One live datagram endpoint per instance. The generation prevents a
  ;; previously closed Shiki value from using a later binding. $reserved is
  ;; set while an unfinished bind owns a socket.
  (global $binding (mut i32) (i32.const 0))
  (global $reserved (mut i32) (i32.const 0))
  (global $generation (mut i64) (i64.const 0))
  (global $udp (mut i32) (i32.const 0))
  (global $sender (mut i32) (i32.const 0))
  (global $receiver (mut i32) (i32.const 0))
  (func $udp-cleanup
    global.get $binding if
      global.get $sender call $drop-sender global.get $receiver call $drop-receiver
      global.get $udp call $drop-udp i32.const 0 global.set $binding
    end)
  (func $live (param i64) (result i32)
    local.get 0 global.get $generation i64.eq
    global.get $binding i32.const 0 i32.ne i32.and)
  ;; A bind that was cancelled gives up the binding that nobody received.
  (func $udp-abandon (param $s i32)
    (local $h i32)
    local.get $s i32.load offset=8 i32.const 5 i32.ne if return end
    local.get $s i32.const 36 i32.add call $take local.tee $h if
      local.get $h call $drop-udp i32.const 0 global.set $reserved
    end
    local.get $s i64.load offset=48 call $live if call $udp-cleanup end)
  ;; The guest has released the tokens of every operation before this call.
  (func (export "shiki_Udp.close") (param i32 i32) (result i32)
    local.get 0 i64.load call $live i32.eqz if i32.const 0 return end
    call $udp-cleanup local.get 0)
  (func (export "shiki_Udp.bind") (param $src i32) (param $s i32) (result i32)
    (local $r i32) (local $a i32) (local $socket i32) (local $net i32)
    local.get $s i32.const 5 i32.store offset=8
    call $begin local.set $r
    i32.const 3 local.get $src i32.const 0 call $lookup local.tee $a i32.eqz if i32.const 1 return end
    global.get $binding global.get $reserved i32.or if i32.const 0 return end
    local.get $s local.get $a i32.load offset=44 i32.store offset=40
    local.get $a i32.load offset=16 local.get $r call $udp-new
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $s local.get $r i32.load offset=4 local.tee $socket i32.store offset=36
    i32.const 1 global.set $reserved
    local.get $socket call $network local.tee $net local.get $a local.get $r call $bind
    local.get $net call $drop-network
    local.get $r i32.load8_u if local.get $s call $failed return end
    i32.const 3)
  (func (export "shiki_Udp.send_to") (param $src i32) (param $s i32) (result i32)
    (local $a i32)
    local.get $s i32.const 6 i32.store offset=8
    local.get $src i64.load call $live i32.eqz if i32.const 0 return end
    call $begin drop
    i32.const 4 local.get $src i32.const 8 i32.add global.get $binding call $lookup
    local.tee $a i32.eqz if i32.const 1 return end
    local.get $src i32.load offset=20 i32.const 65507 i32.gt_u if i32.const 0 return end
    local.get $s local.get $a global.get $rules i32.sub i32.store offset=40
    local.get $s local.get $src i64.load i64.store offset=48
    i32.const 3)
  (func (export "shiki_Udp.recv_from") (param $src i32) (param $s i32) (result i32)
    local.get $s i32.const 7 i32.store offset=8
    local.get $src i64.load call $live i32.eqz if i32.const 0 return end
    local.get $s local.get $src i64.load i64.store offset=48
    i32.const 3)
  (func $udp-step (param $s i32) (param $r i32) (result i32)
    local.get $s i32.load offset=8 i32.const 5 i32.eq if local.get $s local.get $r call $bind-step return end
    ;; Another task may have closed the socket while this one waited.
    local.get $s i64.load offset=48 call $live i32.eqz if i32.const 0 return end
    local.get $s i32.load offset=8 i32.const 6 i32.eq if local.get $s local.get $r call $send-step return end
    local.get $s local.get $r call $receive-step)
  (func $bind-step (param $s i32) (param $r i32) (result i32)
    (local $socket i32)
    local.get $s i32.load offset=36 local.tee $socket local.get $r call $udp-finish
    local.get $r call $would-block if
      local.get $s local.get $socket call $udp-subscribe call $pending return
    end
    local.get $r i32.load8_u if local.get $s call $failed return end
    local.get $socket i32.const 0
    i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0
    i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0
    local.get $r call $udp-stream
    local.get $r i32.load8_u if local.get $s call $failed return end
    local.get $r i32.load offset=4 global.set $receiver
    local.get $r i32.load offset=8 global.set $sender
    local.get $s i32.const 36 i32.add call $take global.set $udp
    i32.const 0 global.set $reserved
    local.get $s i32.load offset=40 global.set $binding
    global.get $generation i64.const 1 i64.add global.set $generation
    local.get $s global.get $generation i64.store offset=48
    i32.const 4)
  (func $send-step (param $s i32) (param $r i32) (result i32)
    (local $a i32) (local $msg i32)
    global.get $sender local.get $r call $check-send
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $r i64.load offset=8 i64.eqz if
      local.get $s global.get $sender call $send-subscribe call $pending return
    end
    call $policy local.get $s i32.load offset=40 i32.add local.set $a
    i32.const 48 call $space local.set $msg
    local.get $msg local.get $s i64.load offset=56 i64.store
    local.get $msg i32.const 1 i32.store offset=8
    local.get $msg local.get $a i32.load offset=16 i32.store offset=12
    local.get $msg local.get $a i32.load offset=20 i32.store offset=16
    local.get $a i32.load offset=16 if
      local.get $msg i32.const 0 i32.store offset=20
      local.get $msg i32.const 24 i32.add local.get $a i32.const 24 i32.add i32.const 20 memory.copy
    else
      local.get $msg local.get $a i32.load offset=24 i32.store offset=18
    end
    global.get $sender local.get $msg i32.const 1 local.get $r call $send
    local.get $r i32.load8_u if i32.const 0 return end
    ;; A datagram that was not accepted is tried again.
    i32.const 3 i32.const 4 local.get $r i64.load offset=8 i64.eqz select)
  ;; What is received is the offset of the policy record, a pad and the data.
  (func $receive-step (param $s i32) (param $r i32) (result i32)
    (local $rules i32) (local $p i32) (local $msg i32) (local $out i32) (local $n i32)
    global.get $receiver i64.const 1 local.get $r call $receive
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $r i32.load offset=8 i32.eqz if
      local.get $s global.get $receiver call $receive-subscribe call $pending return
    end
    local.get $r i32.load offset=4 local.set $msg
    call $policy local.tee $rules local.set $p
    loop $match
      ;; The datagram of an unlisted sender is dropped.
      local.get $p i32.load i32.eqz if i32.const 3 return end
      local.get $p i32.load i32.const 4 i32.eq
      local.get $p i32.load offset=4 global.get $binding i32.eq i32.and
      local.get $p i32.load offset=20 local.get $msg i32.load16_u offset=12 i32.eq i32.and
      local.get $p i32.load offset=16 local.get $msg i32.load8_u offset=8 i32.eq i32.and if
        local.get $p i32.const 24 i32.add local.get $msg
        i32.const 20 i32.const 14 local.get $p i32.load offset=16 select i32.add
        i32.const 20 i32.const 4 local.get $p i32.load offset=16 select call $equal if
          local.get $msg i32.load offset=4 i32.const 8 i32.add local.tee $n call $space local.tee $out
          local.get $p local.get $rules i32.sub i32.store
          local.get $out i32.const 8 i32.add local.get $msg i32.load local.get $msg i32.load offset=4 memory.copy
          local.get $s local.get $out i32.store offset=68
          local.get $s local.get $n i32.store offset=72
          i32.const 4 return
        end
      end
      local.get $p local.get $p i32.load offset=12 i32.add local.set $p br $match
    end unreachable)
  (func $udp-finished (param $s i32) (param $r i32) (result i32)
    (local $p i32)
    local.get $s i32.load offset=8 i32.const 7 i32.eq if
      call $policy local.get $s i32.load offset=68 i32.load i32.add local.set $p
      local.get $r local.get $p i32.const 48 i32.add i32.store
      local.get $r local.get $p i32.load offset=8 i32.store offset=4
      local.get $r local.get $s i32.load offset=68 i32.const 8 i32.add i32.store offset=8
      local.get $r local.get $s i32.load offset=72 i32.const 8 i32.sub i32.store offset=12
    else
      local.get $r local.get $s i64.load offset=48 i64.store
    end local.get $r)
