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

  (func (export "shiki_Tcp.exchange") (param $src i32) (param i32) (result i32)
    (local $r i32) (local $a i32) (local $s i32) (local $net i32)
    (local $in i32) (local $out i32) (local $dst i32) (local $ok i32)
    call $begin local.set $r
    i32.const 1 local.get $src i32.const 0 call $lookup local.tee $a i32.eqz if i32.const 1 return end
    local.get $src i32.load offset=12 i32.const 65536 i32.gt_u if i32.const 0 return end
    local.get $a i32.load offset=16 local.get $r call $tcp-new
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $r i32.load offset=4 local.set $s
    local.get $s call $network local.tee $net local.get $a local.get $r call $connect
    local.get $net call $drop-network
    block $end
      local.get $r i32.load8_u br_if $end
      loop $connecting
        local.get $s local.get $r call $tcp-finish
        local.get $r i32.load8_u if
          local.get $r i32.load8_u offset=4 i32.const 8 i32.ne br_if $end
          local.get $s call $tcp-subscribe call $wait br $connecting
        end
      end
      local.get $r i32.load offset=4 local.set $in
      local.get $r i32.load offset=8 local.set $out
      local.get $out local.get $src i32.const 8 i32.add local.get $r call $write-all local.set $ok
      local.get $out call $drop-out
      local.get $s i32.const 1 local.get $r call $shutdown
      local.get $ok local.get $r i32.load8_u i32.eqz i32.and if
        local.get $in i32.const 8 call $space local.tee $dst local.get $r call $read-all local.set $ok
      else i32.const 0 local.set $ok end
      local.get $in call $drop-in
    end
    local.get $s call $drop-tcp
    local.get $dst i32.const 0 local.get $ok select)

  ;; Resolve only approved names and ports. Intersect the numeric results
  ;; with network, returning the canonical spelling from the grant.
  (func (export "shiki_Dns.resolve") (param $src i32) (param i32) (result i32)
    (local $r i32) (local $net i32) (local $stream i32) (local $rules i32)
    (local $p i32) (local $count i32) (local $list i32) (local $slot i32)
    (local $dst i32) (local $port i32)
    call $begin local.set $r
    i32.const 2 local.get $src i32.const 0 call $lookup i32.eqz if i32.const 1 return end
    local.get $src i64.load offset=8 i64.const 65535 i64.gt_u if i32.const 1 return end
    local.get $src i32.load offset=8 local.set $port
    call $policy local.tee $rules local.set $p
    block $end loop $count
      local.get $p i32.load i32.eqz br_if $end
      local.get $p i32.load i32.const 1 i32.eq
      local.get $p i32.load offset=20 local.get $port i32.eq i32.and if
        local.get $count i32.const 1 i32.add local.set $count
      end
      local.get $p local.get $p i32.load offset=12 i32.add local.set $p br $count
    end end
    local.get $count i32.eqz if i32.const 1 return end
    i32.const 8 call $space local.set $dst
    local.get $count i32.const 8 i32.mul call $space local.tee $list local.set $slot
    call $network local.tee $net local.get $src i32.load local.get $src i32.load offset=4
    local.get $r call $resolve
    local.get $net call $drop-network
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $r i32.load offset=4 local.set $stream
    block $done loop $next
      local.get $stream local.get $r call $next-address
      local.get $r i32.load8_u if
        local.get $r i32.load8_u offset=2 i32.const 8 i32.ne if
          local.get $stream call $drop-addresses i32.const 0 return
        end
        local.get $stream call $subscribe-address call $wait br $next
      end
      local.get $r i32.load8_u offset=2 i32.eqz br_if $done
      local.get $rules local.set $p
      loop $match
        local.get $p i32.load i32.eqz br_if $next
        local.get $p i32.load i32.const 1 i32.eq
        local.get $p i32.load offset=20 local.get $port i32.eq i32.and
        local.get $p i32.load offset=16 local.get $r i32.load8_u offset=4 i32.eq i32.and if
          local.get $p i32.const 24 i32.add local.get $r i32.const 6 i32.add
          i32.const 16 i32.const 4 local.get $p i32.load offset=16 select call $equal if
            local.get $slot local.get $p i32.const 48 i32.add i32.store
            local.get $slot local.get $p i32.load offset=8 i32.store offset=4
            local.get $slot i32.const 8 i32.add local.set $slot
            ;; Mark this entry consumed in the temporary copy.
            local.get $p i32.const -1 i32.store br $next
          end
        end
        local.get $p local.get $p i32.load offset=12 i32.add local.set $p br $match
      end
    end end
    local.get $stream call $drop-addresses
    local.get $slot local.get $list i32.eq if i32.const 1 return end
    local.get $dst local.get $list i32.store
    local.get $dst local.get $slot local.get $list i32.sub i32.const 8 i32.div_u i32.store offset=4
    local.get $dst)

  ;; One live datagram endpoint per synchronous handler. The generation
  ;; prevents a previously closed Shiki value from using a later binding.
  (global $binding (mut i32) (i32.const 0))
  (global $generation (mut i64) (i64.const 0))
  (global $udp (mut i32) (i32.const 0))
  (global $sender (mut i32) (i32.const 0))
  (global $receiver (mut i32) (i32.const 0))
  (func $udp-cleanup
    global.get $binding if
      global.get $sender call $drop-sender global.get $receiver call $drop-receiver
      global.get $udp call $drop-udp i32.const 0 global.set $binding
    end)
  (func $live (param i32) (result i32)
    local.get 0 i64.load global.get $generation i64.eq
    global.get $binding i32.const 0 i32.ne i32.and)
  (func (export "shiki_Udp.close") (param i32 i32) (result i32)
    local.get 0 call $live i32.eqz if i32.const 0 return end
    call $udp-cleanup local.get 0)
  (func (export "shiki_Udp.bind") (param $src i32) (param i32) (result i32)
    (local $r i32) (local $a i32) (local $s i32) (local $net i32)
    call $begin local.set $r
    i32.const 3 local.get $src i32.const 0 call $lookup local.tee $a i32.eqz if i32.const 1 return end
    global.get $binding if i32.const 0 return end
    local.get $a i32.load offset=16 local.get $r call $udp-new
    local.get $r i32.load8_u if i32.const 0 return end
    local.get $r i32.load offset=4 local.set $s
    local.get $s call $network local.tee $net local.get $a local.get $r call $bind
    local.get $net call $drop-network
    block $failed
      local.get $r i32.load8_u br_if $failed
      loop $binding
        local.get $s local.get $r call $udp-finish
        local.get $r call $would-block if local.get $s call $udp-subscribe call $wait br $binding end
        local.get $r i32.load8_u br_if $failed
      end
      local.get $s i32.const 0
      i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0
      i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0
      local.get $r call $udp-stream
      local.get $r i32.load8_u br_if $failed
      local.get $r i32.load offset=4 global.set $receiver
      local.get $r i32.load offset=8 global.set $sender
      local.get $s global.set $udp
      local.get $a i32.load offset=44 global.set $binding
      global.get $generation i64.const 1 i64.add global.set $generation
      local.get $r global.get $generation i64.store local.get $r return
    end
    local.get $s call $drop-udp i32.const 0)

  (func (export "shiki_Udp.send_to") (param $src i32) (param i32) (result i32)
    (local $r i32) (local $a i32) (local $msg i32)
    local.get $src call $live i32.eqz if i32.const 0 return end
    call $begin local.set $r
    i32.const 4 local.get $src i32.const 8 i32.add global.get $binding call $lookup
    local.tee $a i32.eqz if i32.const 1 return end
    local.get $src i32.load offset=20 i32.const 65507 i32.gt_u if i32.const 0 return end
    i32.const 48 call $space local.set $msg
    local.get $msg local.get $src i64.load offset=16 i64.store
    local.get $msg i32.const 1 i32.store offset=8
    local.get $msg local.get $a i32.load offset=16 i32.store offset=12
    local.get $msg local.get $a i32.load offset=20 i32.store offset=16
    local.get $a i32.load offset=16 if
      local.get $msg i32.const 0 i32.store offset=20
      local.get $msg i32.const 24 i32.add local.get $a i32.const 24 i32.add i32.const 20 memory.copy
    else
      local.get $msg local.get $a i32.load offset=24 i32.store offset=18
    end
    loop $ready
      global.get $sender local.get $r call $check-send
      local.get $r i32.load8_u if i32.const 0 return end
      local.get $r i64.load offset=8 i64.eqz if
        global.get $sender call $send-subscribe call $wait br $ready
      end
      global.get $sender local.get $msg i32.const 1 local.get $r call $send
      local.get $r i32.load8_u if i32.const 0 return end
      local.get $r i64.load offset=8 i64.eqz br_if $ready
    end local.get $r)

  (func (export "shiki_Udp.recv_from") (param $src i32) (param i32) (result i32)
    (local $r i32) (local $rules i32) (local $p i32) (local $msg i32) (local $mark i64)
    local.get $src call $live i32.eqz if i32.const 0 return end
    call $begin local.set $r call $policy local.set $rules
    global.get $cursor local.set $mark
    loop $next
      ;; An unlisted sender must not consume space across retries.
      local.get $mark global.set $cursor
      global.get $receiver i64.const 1 local.get $r call $receive
      local.get $r i32.load8_u if i32.const 0 return end
      local.get $r i32.load offset=8 i32.eqz if
        global.get $receiver call $receive-subscribe call $wait br $next
      end
      local.get $r i32.load offset=4 local.set $msg
      local.get $rules local.set $p
      loop $match
        local.get $p i32.load i32.eqz br_if $next
        local.get $p i32.load i32.const 4 i32.eq
        local.get $p i32.load offset=4 global.get $binding i32.eq i32.and
        local.get $p i32.load offset=20 local.get $msg i32.load16_u offset=12 i32.eq i32.and
        local.get $p i32.load offset=16 local.get $msg i32.load8_u offset=8 i32.eq i32.and if
          local.get $p i32.const 24 i32.add local.get $msg
          i32.const 20 i32.const 14 local.get $p i32.load offset=16 select i32.add
          i32.const 20 i32.const 4 local.get $p i32.load offset=16 select call $equal if
            local.get $r local.get $p i32.const 48 i32.add i32.store
            local.get $r local.get $p i32.load offset=8 i32.store offset=4
            local.get $r local.get $msg i64.load i64.store offset=8 local.get $r return
          end
        end
        local.get $p local.get $p i32.load offset=12 i32.add local.set $p br $match
      end
    end unreachable)
