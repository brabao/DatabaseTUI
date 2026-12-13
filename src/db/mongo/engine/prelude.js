// The shell prelude. It runs once per engine, before any statement, and is called with
// the host object of plain Rust functions. Nothing here is the barrier: user code may
// replace `print` or anything else defined here, but not `__dbtui` (non-writable,
// non-configurable, frozen), and every check lives in the Rust functions behind it.
//
// The builtins used after this function returns are kept in constants here, before any
// user code runs, so replacing `Date.prototype.getTime` or `JSON.parse` later changes
// nothing below.
(function (host) {
  "use strict";
  const defineProperty = Object.defineProperty;
  const freeze = Object.freeze;
  const getOwnPropertyDescriptor = Object.getOwnPropertyDescriptor;
  const getOwnPropertyNames = Object.getOwnPropertyNames;
  const setPrototypeOf = Object.setPrototypeOf;
  const apply = Reflect.apply;
  const parseJSON = JSON.parse;
  const toNumber = Number;
  const NativeDate = Date;
  const NativeRegExp = RegExp;
  const dateGetTime = Date.prototype.getTime;
  const regExpGetter = (name) =>
    getOwnPropertyDescriptor(NativeRegExp.prototype, name).get;
  const regExpSource = regExpGetter("source");
  // The flags BSON keeps, in BSON's (alphabetical) order.
  const regExpFlags = [
    [regExpGetter("ignoreCase"), "i"],
    [regExpGetter("multiline"), "m"],
    [regExpGetter("dotAll"), "s"],
    [regExpGetter("unicode"), "u"],
  ];
  const make = host.bson;
  const extjson = host.extjson;

  // Non-enumerable methods, as on the builtin prototypes.
  function methods(proto, defs) {
    const names = getOwnPropertyNames(defs);
    for (let k = 0; k < names.length; k++) {
      defineProperty(proto, names[k], {
        value: defs[names[k]],
        writable: true,
        enumerable: false,
        configurable: true,
      });
    }
    return proto;
  }

  // The BSON types (plan decision 24). The values are made in Rust (`__dbtui.bson`), which
  // checks the arguments, and are objects of the prototypes below with an own,
  // non-enumerable `__bson` brand and read-only content (`engine/convert.rs`).
  function ObjectId(hex) {
    return make("ObjectId", hex);
  }
  function NumberLong(n) {
    return make("NumberLong", n);
  }
  function NumberDecimal(s) {
    return make("NumberDecimal", s);
  }
  function BinData(subtype, base64) {
    return make("BinData", subtype, base64);
  }
  function UUID(hex) {
    return make("UUID", hex);
  }
  function Timestamp(t, i) {
    return make("Timestamp", t, i);
  }
  function MinKey() {
    return make("MinKey");
  }
  function MaxKey() {
    return make("MaxKey");
  }
  // A `Date`: no prototype of its own.
  function ISODate(s) {
    return make("ISODate", s);
  }
  // A number; under `new` (which would drop a number for an empty `this`) a boxed Int32.
  function NumberInt(n) {
    return make(new.target ? "new NumberInt" : "NumberInt", n);
  }

  // What every BSON value shows: its relaxed Extended JSON.
  const bsonValue = methods(
    {},
    {
      toString() {
        return extjson(this);
      },
      toJSON() {
        return parseJSON(extjson(this));
      },
    },
  );
  const typed = (ctor, defs) =>
    methods(setPrototypeOf(ctor.prototype, bsonValue), defs);
  typed(ObjectId, {
    toHexString() {
      return this.value;
    },
  });
  typed(NumberInt, {
    valueOf() {
      return toNumber(this.value);
    },
  });
  typed(NumberLong, {
    toNumber() {
      return toNumber(this.value);
    },
    valueOf() {
      return toNumber(this.value);
    },
  });
  typed(NumberDecimal, {});
  typed(BinData, {});
  typed(Timestamp, {});
  typed(MinKey, {});
  typed(MaxKey, {});
  // A UUID is binary data of subtype 4.
  UUID.prototype = BinData.prototype;

  defineProperty(host, "types", {
    value: freeze({
      protos: freeze({
        int: NumberInt.prototype,
        oid: ObjectId.prototype,
        long: NumberLong.prototype,
        decimal: NumberDecimal.prototype,
        binary: BinData.prototype,
        timestamp: Timestamp.prototype,
        minKey: MinKey.prototype,
        maxKey: MaxKey.prototype,
        // Regular expressions `RegExp` refuses, and the types with no shell constructor.
        regex: setPrototypeOf({}, bsonValue),
        other: setPrototypeOf({}, bsonValue),
      }),
      // The converter calls these only on a real `Date` / `RegExp` (checked in Rust).
      dateMs(d) {
        return apply(dateGetTime, d, []);
      },
      newDate(ms) {
        return new NativeDate(ms);
      },
      // The source and the BSON flags of a regular expression, read from its internal
      // slots (not from properties user code can shadow).
      regexParts(r) {
        let flags = "";
        for (let k = 0; k < regExpFlags.length; k++) {
          if (apply(regExpFlags[k][0], r, [])) flags += regExpFlags[k][1];
        }
        return [apply(regExpSource, r, []), flags];
      },
      // `null` when the pattern is not valid JavaScript.
      newRegExp(pattern, flags) {
        try {
          return new NativeRegExp(pattern, flags);
        } catch (e) {
          return null;
        }
      },
    }),
    writable: false,
    enumerable: false,
    configurable: false,
  });

  defineProperty(globalThis, "__dbtui", {
    value: freeze(host),
    writable: false,
    enumerable: false,
    configurable: false,
  });

  globalThis.print = host.print;
  globalThis.printjson = host.printjson;
  globalThis.console = { log: host.print };
  globalThis.ObjectId = ObjectId;
  globalThis.ISODate = ISODate;
  globalThis.NumberInt = NumberInt;
  globalThis.NumberLong = NumberLong;
  globalThis.NumberDecimal = NumberDecimal;
  globalThis.UUID = UUID;
  globalThis.BinData = BinData;
  globalThis.Timestamp = Timestamp;
  globalThis.MinKey = MinKey;
  globalThis.MaxKey = MaxKey;
})
