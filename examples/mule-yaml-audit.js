async function main() {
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
  await walk(".");
  files.sort();

  const keysByFile = [];
  const keys = [];
  for (const file of files) {
    const fileKeys = await fs.yamlKeys(file);
    keysByFile.push(fileKeys);
    for (const key of fileKeys) {
      if (!keys.includes(key)) keys.push(key);
    }
  }
  keys.sort();

  function escapeCell(value) {
    return value.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/\\/g, "\\\\").replace(/\|/g, "\\|");
  }

  const lines = [];
  lines.push(["Key"].concat(files).concat(["All"]).map(escapeCell).join(" | ").replace(/^/, "| ").replace(/$/, " |"));
  lines.push(["---"].concat(files.map(function () { return "---"; })).concat(["---"]).join(" | ").replace(/^/, "| ").replace(/$/, " |"));
  let common = 0;
  for (const key of keys) {
    const cells = [];
    let presentEverywhere = files.length > 0;
    for (const fileKeys of keysByFile) {
      const present = fileKeys.includes(key);
      cells.push(present ? "Y" : "-");
      if (!present) presentEverywhere = false;
    }
    if (presentEverywhere) common++;
    lines.push([escapeCell(key)].concat(cells).concat([presentEverywhere ? "Y" : "-"]).join(" | ").replace(/^/, "| ").replace(/$/, " |"));
  }
  await fs.writeText("mule-yaml-report.md", lines.join("\n"));
  return { files: files.length, keys: keys.length, common: common };
}