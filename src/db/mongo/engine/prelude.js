// The shell prelude. It runs once per engine, before any statement, and is called with
// the host object of plain Rust functions. Nothing here is the barrier: user code may
// replace `print` or anything else defined here, but not `__dbtui` (non-writable,
// non-configurable, frozen), and every check lives in the Rust functions behind it.
(function (host) {
  "use strict";
  const defineProperty = Object.defineProperty;
  const freeze = Object.freeze;

  defineProperty(globalThis, "__dbtui", {
    value: freeze(host),
    writable: false,
    enumerable: false,
    configurable: false,
  });

  globalThis.print = host.print;
  globalThis.printjson = host.printjson;
  globalThis.console = { log: host.print };
})
