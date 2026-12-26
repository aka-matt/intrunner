async function main(args = {}) {
  const pom = await scripts.run("mule-pom-audit", {path: args.pom || "pom.xml"});
  const yaml = await scripts.run("mule-yaml-audit", {dir: args.yaml || "."});
  const xml = await scripts.run("mule-xml-summary", {dir: args.xml || "src/main/mule"});
  return {pom, yaml, xml};
}
