// Only the worker reads this queue. Every operation crosses the parent policy boundary.
const __step = (() => {
  const queue = [];
  const stringify = JSON.stringify;
  let current, result;
  function method(op) {
    return (...args) => new Promise(resolve => {
      queue.push({message: stringify([op, args]), resolve});
    });
  }
  globalThis.fs = {pomInfo: method("pomInfo"), entries: method("entries"), yamlKeys: method("yamlKeys"), readText: method("read"), list: method("list"), writeText: method("write")};
  globalThis.io = {print: method("print"), ask: method("ask")};
  globalThis.system = {usage: method("usage")};
  globalThis.net = {request: method("net")};
  globalThis.ai = {ask: method("ai")};
  return function(action, value) {
    if (action === 0) {
      main().then(v => {
        if (stringify(v) !== undefined) result = stringify(["done", [v]]);
      });
    } else if (action === 1) {
      current.resolve(value);
      current = undefined;
    } else {
      current = queue.shift();
      return current ? current.message : result;
    }
  };
})();
__step;
