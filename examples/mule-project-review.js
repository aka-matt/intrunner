async function main(args = {}) {
  const format = args.format || "json";
  if (format !== "json" && format !== "markdown") throw new Error("Expected json or markdown");
  const pom = await scripts.run("mule-pom-audit", {path: args.pom || "pom.xml"});
  const yaml = await scripts.run("mule-yaml-audit", {dir: args.yaml || "."});
  const xml = await scripts.run("mule-xml-summary", {dir: args.xml || "src/main/mule"});
  const result = {pom, yaml, xml};
  if (format === "markdown") return await scripts.run("mule-report-markdown", result);
  return result;
}
