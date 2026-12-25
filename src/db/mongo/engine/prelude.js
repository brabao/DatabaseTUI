// The shell prelude. It runs once per engine, before any statement, and is called with
// the host object of plain Rust functions. Nothing here is the barrier: user code may
// replace `print`, `db` or anything else defined here, but not `__dbtui` (non-writable,
// non-configurable, frozen), and every check lives in the Rust functions behind it
// (`__dbtui.call` classifies and refuses before any I/O; `engine/shell.rs`).
//
// The builtins used after this function returns are kept in constants here, before any
// user code runs, so replacing `Date.prototype.getTime`, `JSON.parse`, `Proxy` or
// `Reflect.apply` later changes nothing below. Code that runs after this function
// returns calls no method of a builtin prototype (`.call`, `.apply`, `.map`...), and gives
// `defineProperty` only descriptors with no prototype: it reads the fields a descriptor does
// not have (`get`, `set`) from `Object.prototype`, where user code may have put a getter.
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
  const NativeProxy = Proxy;
  const NativeString = String;
  const NativeWeakMap = WeakMap;
  const weakGet = WeakMap.prototype.get;
  const weakSet = WeakMap.prototype.set;
  // The replies of writes (`shell.reply` below).
  const replies = new WeakSet();
  const replyAdd = WeakSet.prototype.add;
  const replyHas = WeakSet.prototype.has;
  const NativeFinalizationRegistry = FinalizationRegistry;
  const registerFinalizer = FinalizationRegistry.prototype.register;
  const hasOwn = Object.prototype.hasOwnProperty;
  const root = globalThis;
  // QuickJS-ng calls `Error.prepareStackTrace` and reads `Error.stackTraceLimit` (its
  // V8-style hooks) whenever it makes an error, the uncatchable one of a refusal included.
  // Fixed here, making an error runs no user code: the refusal itself runs none (what may
  // still run after it is in the engine's module documentation).
  defineProperty(Error, "prepareStackTrace", {
    value: undefined,
    writable: false,
    enumerable: false,
    configurable: false,
  });
  defineProperty(Error, "stackTraceLimit", {
    value: Error.stackTraceLimit,
    writable: false,
    enumerable: false,
    configurable: false,
  });
  const make = host.bson;
  const extjson = host.extjson;
  const call = host.call;
  const cursorOp = host.cursor;
  const noMethod = host.noMethod;
  const notBound = host.notBound;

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

  // The shell API (spec §7.4, plan decisions 25 and 39). `db`, its collections and the
  // cursors are `Proxy` objects; `shells` maps each one to its record, which user code
  // cannot reach: a method called on anything else throws.
  const shells = new NativeWeakMap();
  const recordOf = (o) => apply(weakGet, shells, [o]);
  function receiver(self, kind, name) {
    const rec = recordOf(self);
    if (rec === undefined || rec.kind !== kind) notBound(kind, name);
    return rec;
  }

  // The one `Proxy` handler of the three kinds. `get` gives a method of the object, else a
  // child: for the database and a collection the collection of that name (`db.c.sub` is
  // `c.sub`, as in mongosh), for a cursor a function that throws "not a method". Symbols
  // and `then` are `undefined` (or `await` would take the object for a promise), and
  // `toString`, `toJSON` and `valueOf` are the object's own. A collection's target is a
  // function: calling a collection obtained by a typo (`db.c.fnd()`) throws "not a method"
  // of the object it was read from. The handler has no prototype, so a trap added to
  // `Object.prototype` is not one.
  function shellProxy(target, rec) {
    const proxy = new NativeProxy(target, {
      __proto__: null,
      get(t, key) {
        if (typeof key === "symbol" || key === "then") return undefined;
        if (key === "toString" || key === "toJSON") return () => rec.label;
        if (key === "valueOf") return valueOf;
        if (apply(hasOwn, rec.methods, [key])) return rec.methods[key];
        // A proxy must report a non-configurable own property as it is (`__cursor`).
        const own = getOwnPropertyDescriptor(t, key);
        if (own !== undefined && !own.configurable) return own.value;
        return child(rec, key);
      },
      apply() {
        return noMethod(rec.parent.kind, rec.leaf, rec.parent.names);
      },
    });
    apply(weakSet, shells, [proxy, rec]);
    return proxy;
  }
  function valueOf() {
    return this;
  }
  function child(rec, key) {
    if (rec.kind === "database") return collection(rec.db, key, rec, key);
    if (rec.kind === "collection")
      return collection(rec.db, rec.coll + "." + key, rec, key);
    return function () {
      return noMethod("cursor", key, rec.names);
    };
  }

  // A frozen table of methods with no prototype, and its names (Rust sorts them).
  function table(defs) {
    return freeze(setPrototypeOf(defs, null));
  }
  const namesOf = (t) => freeze(getOwnPropertyNames(t));

  // A method that sends the operation to `__dbtui.call`, which classifies it, refuses it
  // or runs it (`find` and `aggregate` answer a cursor, made below by `cursor`).
  function operation(kind, name) {
    return function (...args) {
      const rec = receiver(this, kind, name);
      const coll = kind === "collection" ? rec.coll : null;
      return call(name, rec.db, coll, args);
    };
  }
  function operations(t, kind, names) {
    for (const name of names) t[name] = operation(kind, name);
    return t;
  }

  // Cursors: the state (request, what was read) is in Rust, indexed by the id; the object
  // only holds the id, in `__cursor` too, where the conversion of a statement's final
  // value finds it. Rust makes every cursor object (`shell.cursor`), so a cursor nothing
  // refers to any more is closed, whoever asked for it.
  const closer = new NativeFinalizationRegistry((id) => cursorOp(id, "close", []));
  function modifier(name) {
    return function (value) {
      cursorOp(receiver(this, "cursor", name).id, name, [value]);
      return this;
    };
  }
  function reader(name) {
    return function () {
      return cursorOp(receiver(this, "cursor", name).id, name, []);
    };
  }
  // Calls `fn` on every document left, one server batch at a time.
  function each(self, name, fn) {
    const id = receiver(self, "cursor", name).id;
    for (;;) {
      const batch = cursorOp(id, "batch", []);
      const n = batch.length;
      if (n === 0) return;
      for (let k = 0; k < n; k++) apply(fn, undefined, [batch[k]]);
    }
  }
  function cursorTable(find) {
    const t = {
      batchSize: modifier("batchSize"),
      maxTimeMS: modifier("maxTimeMS"),
      hint: modifier("hint"),
      explain(verbosity) {
        const { id } = receiver(this, "cursor", "explain");
        return cursorOp(id, "explain", [verbosity]);
      },
      pretty() {
        receiver(this, "cursor", "pretty");
        return this;
      },
      toArray: reader("toArray"),
      hasNext: reader("hasNext"),
      next: reader("next"),
      forEach(fn) {
        each(this, "forEach", fn);
      },
      map(fn) {
        const out = [];
        let k = 0;
        each(this, "map", (doc) => {
          defineProperty(out, k++, {
            __proto__: null,
            value: apply(fn, undefined, [doc]),
            writable: true,
            enumerable: true,
            configurable: true,
          });
        });
        return out;
      },
    };
    // An aggregation cursor has no query to change (the pipeline says it) nor a count.
    if (find) {
      t.sort = modifier("sort");
      t.limit = modifier("limit");
      t.skip = modifier("skip");
      t.project = modifier("project");
      t.projection = modifier("projection");
      t.count = reader("count");
    }
    return table(t);
  }
  const findCursorMethods = cursorTable(true);
  const findCursorNames = namesOf(findCursorMethods);
  const aggregateCursorMethods = cursorTable(false);
  const aggregateCursorNames = namesOf(aggregateCursorMethods);
  function cursor(id, methods, names) {
    const target = setPrototypeOf({}, methods);
    defineProperty(target, "__cursor", {
      __proto__: null,
      value: id,
      writable: false,
      enumerable: false,
      configurable: false,
    });
    const rec = { __proto__: null, kind: "cursor", id, label: "cursor", methods, names };
    const proxy = shellProxy(target, rec);
    apply(registerFinalizer, closer, [proxy, id]);
    return proxy;
  }

  // Collections.
  const collectionMethods = table(
    operations(
      {
        getName() {
          return receiver(this, "collection", "getName").coll;
        },
        getFullName() {
          const rec = receiver(this, "collection", "getFullName");
          return rec.db + "." + rec.coll;
        },
        find: operation("collection", "find"),
        aggregate: operation("collection", "aggregate"),
      },
      "collection",
      [
        "findOne",
        "countDocuments",
        "count",
        "estimatedDocumentCount",
        "distinct",
        "getIndexes",
        "stats",
        "insertOne",
        "insertMany",
        "updateOne",
        "updateMany",
        "replaceOne",
        "deleteOne",
        "deleteMany",
        "findOneAndUpdate",
        "findOneAndReplace",
        "findOneAndDelete",
        "bulkWrite",
        "createIndex",
        "createIndexes",
        "dropIndex",
        "dropIndexes",
        "drop",
        "renameCollection",
      ],
    ),
  );
  const collectionNames = namesOf(collectionMethods);
  function collection(db, coll, parent, leaf) {
    const rec = {
      __proto__: null,
      kind: "collection",
      db,
      coll,
      label: db + "." + coll,
      methods: collectionMethods,
      names: collectionNames,
      parent,
      leaf,
    };
    return shellProxy(setPrototypeOf(() => {}, collectionMethods), rec);
  }

  // The database. `adminCommand` runs on `admin` (the Rust side picks the database).
  const databaseMethods = table(
    operations(
      {
        getName() {
          return receiver(this, "database", "getName").db;
        },
        getSiblingDB(name) {
          receiver(this, "database", "getSiblingDB");
          return database(NativeString(name));
        },
        getCollection(name) {
          const rec = receiver(this, "database", "getCollection");
          const coll = NativeString(name);
          return collection(rec.db, coll, rec, coll);
        },
        aggregate: operation("database", "aggregate"),
      },
      "database",
      [
        "getCollectionNames",
        "getCollectionInfos",
        "runCommand",
        "adminCommand",
        "stats",
        "createCollection",
        "createView",
        "dropDatabase",
      ],
    ),
  );
  const databaseNames = namesOf(databaseMethods);
  function database(name) {
    const rec = {
      __proto__: null,
      kind: "database",
      db: name,
      label: name,
      methods: databaseMethods,
      names: databaseNames,
    };
    return shellProxy(setPrototypeOf({}, databaseMethods), rec);
  }

  // What the engine calls: the `db` of a database, for the start and for `use`; the database
  // `db` is on after a statement; the name a statement that ends with `db` or a collection
  // shows; the object of a new cursor; and the mark of a write's reply, which goes to the log
  // and not to the grid when a statement ends with it.
  function name(v) {
    const rec = recordOf(v);
    return rec === undefined || rec.kind === "cursor" ? undefined : rec.label;
  }
  // The name of the database the global `db` is, after a statement. It is looked at as a
  // property that holds a value, so no getter runs, and a proxy a script made is not in
  // `shells`. A name no server takes (empty, or of 64 bytes or more) is none.
  function current() {
    const own = getOwnPropertyDescriptor(root, "db");
    if (own === undefined || !apply(hasOwn, own, ["value"])) return undefined;
    const rec = recordOf(own.value);
    if (rec === undefined || rec.kind !== "database") return undefined;
    return rec.db.length > 0 && rec.db.length < 64 ? rec.db : undefined;
  }
  function newCursor(id, find) {
    return find
      ? cursor(id, findCursorMethods, findCursorNames)
      : cursor(id, aggregateCursorMethods, aggregateCursorNames);
  }
  function reply(v) {
    apply(replyAdd, replies, [v]);
    return v;
  }
  function isReply(v) {
    return apply(replyHas, replies, [v]);
  }
  defineProperty(host, "shell", {
    value: freeze({
      __proto__: null,
      database,
      current,
      name,
      cursor: newCursor,
      reply,
      isReply,
    }),
    writable: false,
    enumerable: false,
    configurable: false,
  });

  // What the text that a `SELECT` becomes uses (`session/select.rs`), whatever the scripts of
  // the session put in the globals of these names.
  defineProperty(host, "sql", {
    __proto__: null,
    value: freeze({ __proto__: null, ObjectId, ISODate, NumberLong, UUID, Date: NativeDate }),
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
