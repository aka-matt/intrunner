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
  const readMule = method("muleXml");
  async function muleXml(...args) {
    const root = await readMule(...args);
    const flows = [], subFlows = [], globals = [], elements = [];
    function visit(node) {
      elements.push(node);
      for (const child of node.children) visit(child);
    }
    for (const child of root.children) {
      const core = child.namespace === root.namespace;
      if (core && child.localName === "flow") flows.push(child);
      else if (core && child.localName === "sub-flow") subFlows.push(child);
      else globals.push(child);
      visit(child);
    }
    // Indexes reference the tree. Keep JSON.stringify(root) linear in its size.
    Object.defineProperties(root, {
      flows: {value: flows}, subFlows: {value: subFlows},
      globals: {value: globals}, elements: {value: elements}
    });
    return root;
  }
  globalThis.fs = {muleXml, pomInfo: method("pomInfo"), entries: method("entries"), yamlKeys: method("yamlKeys"), readText: method("read"), list: method("list"), writeText: method("write")};
  globalThis.io = {print: method("print"), ask: method("ask")};
  globalThis.system = {usage: method("usage")};
  globalThis.net = {request: method("net")};
  globalThis.ai = {ask: method("ai")};
  globalThis.scripts = {list: method("scripts.list"), info: method("scripts.info"), run: method("scripts.run")};
  return function(action, value) {
    if (action === 0) {
      main(value).then(v => {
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
