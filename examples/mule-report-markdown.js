async function main({pom, yaml, xml}) {
  const lines = [];
  const entities = {
    "&": "&amp;", "<": "&lt;", ">": "&gt;", "|": "&#124;",
    "\\": "&#92;", "`": "&#96;", "[": "&#91;", "]": "&#93;",
    "*": "&#42;", "_": "&#95;"
  };
  const special = /[&<>|\\`\[\]*_]|\r\n?|\n/g;
  function cell(value) {
    const text = String(value ?? "");
    if (!text) return "—";
    return text.replace(special, ch => entities[ch] || "<br>");
  }
  function row(values) {
    lines.push("| " + values.map(cell).join(" | ") + " |");
  }
  function table(title, columns) {
    lines.push("", "## " + title, "");
    row(columns);
    lines.push("|" + "---|".repeat(columns.length));
  }

  const props = [], profiles = [], findings = [];
  const keys = new Set();
  let current;
  for (const item of pom.rows) {
    const {scope, key, value, reviews} = item;
    if (scope === "Properties" && !current && props.length < (pom.properties ?? Infinity)) props.push(item);
    else if (key === "id" && scope === value) {
      current = {id: value, values: new Map()};
      profiles.push(current);
    } else if (current) {
      keys.add(key);
      const mark = reviews.includes("Inherited") ? " (继承)" : "";
      const display = reviews.includes("Missing") ? "缺失" : value + mark;
      const previous = current.values.get(key);
      current.values.set(key, previous === undefined ? display : previous + "; " + display);
    }
    for (const issue of reviews) {
      if (issue !== "Inherited") findings.push([scope, key, issue]);
    }
  }

  let flows = 0, subs = 0, refs = 0;
  for (const file of xml) {
    flows += file.flows.length;
    subs += file.subFlows.length;
    refs += file.flowRefs.length;
  }
  lines.push("# MuleSoft 工程审查", "",
    "项目 " + cell(pom.artifactId) + " · 版本 " + cell(pom.version) +
      (pom.rows.some(r => r.scope === "Project" && r.key === "version" && r.reviews.includes("Inherited")) ? " (继承)" : ""),
    "", props.length + " 个项目属性，" + profiles.length + " 个 Profile，" +
    yaml.paths.length + " 个 YAML 文件，" + xml.length + " 个 XML 文件。");

  if (props.length) {
    table("项目属性", ["属性", "值"]);
    for (const p of props) row([p.key, p.value]);
  }
  if (profiles.length) {
    table("Profile 对比", ["配置项", ...profiles.map(p => p.id)]);
    for (const key of keys) row([key, ...profiles.map(p => p.values.get(key))]);
  }
  if (findings.length) {
    table("POM 审查提示", ["范围", "配置项", "发现"]);
    for (const finding of findings) row(finding);
    lines.push("", "请核对缺失项和覆盖项。未发现直接构建引用的变量仍可能由部署流程使用。");
  }

  lines.push("", "## YAML 配置", "",
    yaml.matrix.length + " 个配置键，其中 " + yaml.common + " 个在所有文件中出现。");
  if (yaml.paths.length) {
    const header = ["配置键", ...yaml.paths, "全部存在"];
    lines.push("");
    row(header);
    lines.push("|" + "---|".repeat(header.length));
    for (const item of yaml.matrix) {
      row([item.key, ...item.present.map(p => p ? "✓" : "—"), item.all ? "是" : "否"]);
    }
  }
  lines.push("", "## XML 流程", "",
    flows + " 个 Flow，" + subs + " 个 Sub-flow，" + refs + " 个 flow-ref。");
  if (xml.length) {
    lines.push("");
    row(["文件", "Flow", "Sub-flow", "引用目标", "全局元素"]);
    lines.push("|---|---|---|---|---|");
    for (const file of xml) {
      row([file.file, file.flows.join("\n"), file.subFlows.join("\n"),
           file.flowRefs.join("\n"), file.globals]);
    }
  }
  return lines.join("\n") + "\n";
}
