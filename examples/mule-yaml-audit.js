async function main(args = {}) {
  const files = [];
  async function walk(path) {
    const entries = await fs.entries(path);
    for (const entry of entries) {
      const child = path === "." ? entry.name : path + "/" + entry.name;
      if (entry.dir) {
        await walk(child);
      } else {
        const lower = entry.name.toLowerCase();
        if (lower.endsWith(".yaml") || lower.endsWith(".yml")) files.push(child);
      }
    }
  }
  await walk(args.dir || ".");
  files.sort();

  const keysByFile = [];
  const keys = [];
  for (const file of files) {
    const fileKeys = await fs.yamlKeys(file);
    keysByFile.push(new Set(fileKeys));
    for (const key of fileKeys) {
      if (!keys.includes(key)) keys.push(key);
    }
  }
  keys.sort();

  const matrix = keys.map(key => {
    const present = keysByFile.map(set => set.has(key));
    return { key, present, all: present.every(Boolean) };
  });
  return {
    files: files.length, keys: keys.length,
    common: matrix.filter(row => row.all).length,
    paths: files, matrix
  };
}
