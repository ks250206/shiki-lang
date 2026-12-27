  ;; ADR 0459. The immutable grant offset and a never-reused id are the
  ;; entire state of a virtual client. No arena addresses survive suspension.
  (global $http-generation (mut i64) (i64.const 0))
  (func (export "shiki_Http.connect") (param $src i32) (param i32) (result i32)
    (local $r i32) (local $p i32)
    call $begin local.set $r
    local.get $src i32.const 0 call $destination local.tee $p i32.const 1 i32.le_u if local.get $p return end
    global.get $http-generation i64.const -1 i64.eq if i32.const 0 return end
    global.get $http-generation i64.const 1 i64.add global.set $http-generation
    local.get $p global.get $rules i32.sub call $http-save i32.eqz if i32.const 0 return end
    local.get $r global.get $http-generation i64.store local.get $r)
  (func (export "shiki_Http.disconnect") (param $src i32) (param i32) (result i32)
    local.get $src i64.load i32.const 1 call $http-find drop call $begin)
  (func (export "shiki_Http.send") (param $src i32) (param $s i32) (result i32)
    local.get $s i32.const 2 i32.store offset=8
    local.get $src local.get $s i32.const 9 i32.const 1 call $http)
  (func (export "shiki_Http.fetch") (param $src i32) (param $s i32) (result i32)
    local.get $s i32.const 2 i32.store offset=8
    local.get $src local.get $s i32.const 9 i32.const 2 call $http)
  (func (export "shiki_Http.numeric") (param $src i32) (param $s i32) (result i32)
    local.get $s i32.const 2 i32.store offset=8
    local.get $src local.get $s i32.const 9 i32.const 3 call $http)

  (func $ascii-lower (param $c i32) (result i32)
    local.get $c i32.const 32 i32.add local.get $c
    local.get $c i32.const 65 i32.sub i32.const 26 i32.lt_u select)
  (func $digit (param $c i32) (result i32)
    local.get $c i32.const 48 i32.sub i32.const 10 i32.lt_u)
  (func $hex-digit (param $c i32) (result i32)
    local.get $c call $digit local.get $c call $ascii-lower i32.const 97 i32.sub i32.const 6 i32.lt_u i32.or)
  ;; Lowercase into a private buffer. Match the grammar of wasi_policy::https_key.
  (func $https-key (param $src i32) (result i32)
    (local $p i32) (local $n i32) (local $key i32) (local $i i32)
    (local $c i32) (local $label i32) (local $letter i32) (local $hex i32) (local $port i32)
    local.get $src i32.load i32.const 8 i32.add local.set $p
    local.get $src i32.load offset=4 i32.const 8 i32.sub local.tee $n i32.const 259 i32.gt_u if i32.const 0 return end
    i32.const 264 call $space local.set $key
    block $host loop $next
      local.get $i local.get $n i32.eq br_if $host
      local.get $p local.get $i i32.add i32.load8_u call $ascii-lower local.tee $c i32.const 58 i32.eq br_if $host
      local.get $key local.get $i i32.add local.get $c i32.store8
      local.get $c i32.const 46 i32.eq if
        local.get $label i32.eqz if i32.const 0 return end
        local.get $key local.get $i i32.add i32.const 1 i32.sub i32.load8_u i32.const 45 i32.eq if i32.const 0 return end
        i32.const 0 local.set $label i32.const 0 local.set $letter i32.const 0 local.set $hex
      else
        local.get $c i32.const 97 i32.sub i32.const 26 i32.lt_u if
          i32.const 1 local.set $letter
        else
          local.get $c call $digit i32.eqz if
            local.get $c i32.const 45 i32.ne local.get $label i32.eqz i32.or if i32.const 0 return end
          end
        end
        local.get $label i32.const 1 i32.eq if
          local.get $key local.get $i i32.add i32.const 1 i32.sub i32.load16_u i32.const 0x7830 i32.eq local.set $hex
        else
          local.get $hex local.get $c call $hex-digit i32.and local.set $hex
        end
        local.get $label i32.const 1 i32.add local.tee $label i32.const 63 i32.gt_u if i32.const 0 return end
      end
      local.get $i i32.const 1 i32.add local.set $i br $next
    end end
    local.get $letter i32.eqz local.get $hex i32.or local.get $i i32.const 253 i32.gt_u i32.or if i32.const 0 return end
    local.get $key local.get $i i32.add i32.const 1 i32.sub i32.load8_u i32.const 45 i32.eq if i32.const 0 return end
    local.get $i local.get $n i32.eq if
      local.get $key local.get $i i32.add i32.const 0x3334343a i32.store
      local.get $n i32.const 4 i32.add local.set $n
    else
      local.get $n local.get $i i32.sub i32.const 6 i32.gt_u if i32.const 0 return end
      local.get $key local.get $i i32.add i32.const 58 i32.store8
      block $done loop $digits
        local.get $i i32.const 1 i32.add local.tee $i local.get $n i32.eq br_if $done
        local.get $p local.get $i i32.add i32.load8_u local.tee $c call $digit i32.eqz if i32.const 0 return end
        local.get $key local.get $i i32.add local.get $c i32.store8
        local.get $port i32.const 10 i32.mul local.get $c i32.add i32.const 48 i32.sub local.tee $port
        i32.const 1 i32.sub i32.const 65535 i32.ge_u if i32.const 0 return end
        br $digits
      end end
      local.get $port i32.eqz if i32.const 0 return end
    end
    local.get $src local.get $key i32.store local.get $src local.get $n i32.store offset=4 i32.const 1)

  ;; mode 0 = direct, 1 = virtual send, 2 = URL, 3 = numeric client.
  ;; Return 0 for malformed input, 1 for denied, or the exact grant record.
  (func $destination (param $src i32) (param $mode i32) (result i32)
    (local $p i32) (local $i i32)
    local.get $mode i32.const 1 i32.eq if
      local.get $src i64.load i32.const 0 call $http-find return
    end
    local.get $src i32.load offset=4 i32.const 8 i32.ge_u if
      local.get $src i32.load i64.load i64.const 0x2f2f3a7370747468 i64.eq if
        local.get $mode i32.const 3 i32.eq if i32.const 0 return end
        local.get $src call $https-key i32.eqz if i32.const 0 return end
        i32.const 6 local.get $src i32.const 0 call $lookup local.tee $p if local.get $p return end
        i32.const 1 return
      end
    end
    i32.const 1 local.get $src i32.const 0 call $lookup local.tee $p if local.get $p return end
    local.get $mode i32.const 3 i32.eq if i32.const 1 return end
    local.get $mode i32.const 2 i32.ne if
      i32.const 5 local.get $src i32.const 0 call $lookup local.tee $p if local.get $p return end
      i32.const 1 return
    end
    ;; URL hosts are already lowercase. Fold only the HTTP grant, never a
    ;; direct request or a numeric socket grant.
    global.get $rules local.set $p
    loop $scan
      local.get $p i32.load i32.eqz if i32.const 1 return end
      block $skip
        local.get $p i32.load i32.const 5 i32.ne br_if $skip
        local.get $p i32.load offset=8 local.get $src i32.load offset=4 i32.ne br_if $skip
        i32.const 0 local.set $i
        loop $compare
          local.get $p local.get $i i32.add i32.load8_u offset=48 call $ascii-lower
          local.get $src i32.load local.get $i i32.add i32.load8_u i32.ne br_if $skip
          local.get $i i32.const 1 i32.add local.tee $i local.get $src i32.load offset=4 i32.lt_u br_if $compare
        end local.get $p return
      end
      local.get $p local.get $p i32.load offset=12 i32.add local.set $p br $scan
    end unreachable)

  (func $valid-target (param $p i32) (param $n i32) (result i32)
    (local $c i32)
    local.get $n i32.const 1 i32.sub i32.const 65536 i32.ge_u if i32.const 0 return end
    local.get $p i32.load8_u i32.const 47 i32.ne if i32.const 0 return end
    local.get $n i32.const 1 i32.gt_u if
      local.get $p i32.load8_u offset=1 i32.const 47 i32.eq if i32.const 0 return end
    end
    loop $next
      local.get $p i32.load8_u local.tee $c i32.const 33 i32.sub i32.const 94 i32.ge_u
      local.get $c i32.const 35 i32.eq i32.or local.get $c i32.const 92 i32.eq i32.or if i32.const 0 return end
      local.get $c i32.const 37 i32.eq if
        local.get $n i32.const 3 i32.lt_u if i32.const 0 return end
        local.get $p i32.load8_u offset=1 call $hex-digit
        local.get $p i32.load8_u offset=2 call $hex-digit i32.and i32.eqz if i32.const 0 return end
      end
      local.get $p i32.const 1 i32.add local.set $p
      local.get $n i32.const 1 i32.sub local.tee $n br_if $next
    end i32.const 1)

  (func $token-byte (param $c i32) (result i32)
    local.get $c call $digit local.get $c call $ascii-lower i32.const 97 i32.sub i32.const 26 i32.lt_u i32.or
    if i32.const 1 return end
    ;; Two 64-bit bitsets for ! # $ % & ' * + - . ^ _ ` | ~
    local.get $c i32.const 128 i32.ge_u if i32.const 0 return end
    i64.const 0x00006cfa00000000 i64.const 0x50000001c0000000 local.get $c i32.const 64 i32.lt_u select
    local.get $c i64.extend_i32_u i64.shr_u i32.wrap_i64 i32.const 1 i32.and)
  ;; WIT field values are bytes. Http.get does not lift response fields
  ;; through the String codec, so check UTF-8 even for discarded fields.
  (func $field-text (param $p i32) (param $n i32) (result i32)
    (local $left i32) (local $lo i32) (local $hi i32) (local $c i32)
    block $done loop $next
      local.get $n i32.eqz br_if $done
      local.get $p i32.load8_u local.set $c
      local.get $left if
        local.get $c local.get $lo i32.lt_u local.get $c local.get $hi i32.gt_u i32.or if i32.const 0 return end
        local.get $left i32.const 1 i32.sub local.set $left
        i32.const 128 local.set $lo i32.const 191 local.set $hi
      else
        local.get $c i32.const 128 i32.lt_u if
          local.get $c i32.const 32 i32.lt_u local.get $c i32.const 9 i32.ne i32.and
          local.get $c i32.const 127 i32.eq i32.or if i32.const 0 return end
        else
          local.get $c i32.const 194 i32.sub i32.const 50 i32.gt_u if i32.const 0 return end
          i32.const 1 local.get $c i32.const 224 i32.ge_u i32.add local.get $c i32.const 240 i32.ge_u i32.add local.set $left
          i32.const 128 local.set $lo i32.const 191 local.set $hi
          local.get $c i32.const 224 i32.eq if i32.const 160 local.set $lo end
          local.get $c i32.const 237 i32.eq if i32.const 159 local.set $hi end
          local.get $c i32.const 240 i32.eq if i32.const 144 local.set $lo end
          local.get $c i32.const 244 i32.eq if i32.const 143 local.set $hi end
        end
      end
      local.get $p i32.const 1 i32.add local.set $p
      local.get $n i32.const 1 i32.sub local.set $n br $next
    end end local.get $left i32.eqz)
  (func $valid-fields (param $h i32) (param $count i32) (param $request-side i32) (result i32)
    (local $remaining i32) (local $p i32) (local $n i32)
    local.get $count i32.const 100 i32.gt_u if i32.const 0 return end
    i32.const 65536 local.get $count i32.const 4 i32.mul i32.sub local.set $remaining
    block $done loop $field
      local.get $count i32.eqz br_if $done
      local.get $h i32.load local.set $p
      local.get $h i32.load offset=4 local.tee $n i32.eqz if i32.const 0 return end
      local.get $n local.get $remaining i32.gt_u if i32.const 0 return end
      local.get $remaining local.get $n i32.sub local.set $remaining
      local.get $request-side if
        local.get $p local.get $n call $denied-field if i32.const 0 return end
      end
      loop $name
        local.get $p i32.load8_u call $token-byte i32.eqz if i32.const 0 return end
        local.get $p i32.const 1 i32.add local.set $p
        local.get $n i32.const 1 i32.sub local.tee $n br_if $name
      end
      local.get $h i32.load offset=8 local.set $p
      local.get $h i32.load offset=12 local.tee $n local.get $remaining i32.gt_u if i32.const 0 return end
      local.get $remaining local.get $n i32.sub local.set $remaining
      local.get $p local.get $n call $field-text i32.eqz if i32.const 0 return end
      local.get $h i32.const 16 i32.add local.set $h
      local.get $count i32.const 1 i32.sub local.set $count br $field
    end end i32.const 1)
