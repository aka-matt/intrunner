async function main(args = {}) {
  const base = args.dir || "src/main/mule";
  const files = [];
  for (const entry of await fs.entries(base)) {
    if (entry.dir || !entry.name.toLowerCase().endsWith(".xml")) continue;
    const doc = await fs.muleXml(base === "." ? entry.name : base + "/" + entry.name);
    const names = nodes => nodes.map(n => n.attributes.name || "");
    const refs = doc.elements.filter(n =>
      n.namespace === doc.namespace && n.localName === "flow-ref"
    );
    files.push({
      file: entry.name,
      flows: names(doc.flows),
      subFlows: names(doc.subFlows),
      globals: doc.globals.length,
      flowRefs: names(refs),
      elements: doc.elements.length,
      textNodes: doc.elements.filter(n => n.text !== "").length
    });
  }
  return files;
}
