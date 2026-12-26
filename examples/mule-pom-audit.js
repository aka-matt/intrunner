async function main() {
  const pom = await fs.pomInfo("pom.xml");
  const properties = pom.properties || [];
  const profiles = pom.profiles || [];
  const buildRefs = new Set(pom.buildRefs || []);
  const rows = [];

  const escape = value => {
    const text = String(value ?? "");
    if (!text.includes("&") && !text.includes("<") && !text.includes(">") &&
        !text.includes("|") && !text.includes("\n") && !text.includes("\r")) return text;
    return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
      .replace(/\|/g, "&#124;").replace(/\r\n|\r|\n/g, "<br>");
  };

  const add = (scope, key, value, reviews = []) => {
    if (key === "") reviews.push("Empty key");
    if (value === "") reviews.push("Empty value");
    rows.push(`| ${escape(scope)} | ${escape(key)} | ${escape(value)} | ${escape([...new Set(reviews)].join("; ") || "OK")} |`);
  };

  const duplicateReviews = (items, keyOf, item) => {
    const key = keyOf(item);
    return key !== "" && items.filter(other => keyOf(other) === key).length > 1
      ? ["Duplicate key"]
      : [];
  };

  add("Project", "artifactId", pom.artifactId);
  add("Project", "version", pom.version, pom.inherited ? ["Inherited"] : []);

  for (const property of properties) {
    add("Properties", property.key, property.value,
      duplicateReviews(properties, item => item.key, property));
  }

  const profileKeys = [];
  const seenKeys = new Set();
  for (const profile of profiles) {
    for (const property of profile.properties || []) {
      if (!seenKeys.has(property.key)) {
        seenKeys.add(property.key);
        profileKeys.push(property.key);
      }
    }
  }


  for (const profile of profiles) {
    const id = profile.id || "";
    const idReviews = !id ? ["Missing profile id"] : profiles.filter(p => p.id === id).length > 1 ? ["Duplicate profile id"] : [];
    add(id, "id", id, idReviews);

    const profileProperties = profile.properties || [];
    const byKey = new Map();
    for (const property of profileProperties) {
      if (!byKey.has(property.key)) byKey.set(property.key, property);
    }

    for (const key of profileKeys) {
      const property = byKey.get(key);
      if (!property) {
        const inherited = properties.find(item => item.key === key);
        add(id, key, inherited ? inherited.value : "-", inherited ? ["Inherited"] : ["Missing"]);
        continue;
      }

      const reviews = duplicateReviews(profileProperties, item => item.key, property);
      if (properties.some(item => item.key === key)) reviews.push("Override");
      if (key === "deploymentEnv" && !property.value.includes("${") && String(property.value).toLowerCase() !== String(id).toLowerCase()) {
        reviews.push("Deployment environment differs from profile id");
      }
      if (key === "replicas" && !String(property.value).includes("$") && !/^[1-9]\d*$/.test(String(property.value))) {
        reviews.push("replicas must be a positive integer");
      }

      const quantity = value => {
        const match = /^(\d+(?:\.\d+)?)(m|Mi|Gi)?$/.exec(String(value));
        if (!match) return null;
        if (key === "cpuReserved" && match[2] && match[2] !== "m") return null;
        if (key === "memoryReserved" && !["Mi", "Gi"].includes(match[2])) return null;
        const factor = { m: 0.001, Mi: 1, Gi: 1024 }[match[2] || ""] ?? 1;
        return Number(match[1]) * factor;
      };
      for (const [reserved, limit] of [["cpuReserved", "cpuLimit"], ["memoryReserved", "memoryLimit"]]) {
        if (key !== reserved || String(property.value).includes("$")) continue;
        const limitProperty = byKey.get(limit) || properties.find(p => p.key === limit);
        if (!limitProperty || String(limitProperty.value).includes("$")) continue;
        const amount = quantity(property.value);
        const maximum = quantity(limitProperty.value);
        if (amount !== null && maximum !== null && amount > maximum) reviews.push(`${reserved} above ${limit}`);
      }
      if (!buildRefs.has(key)) reviews.push("No direct build reference");
      add(id, key, property.value, reviews);
    }

    for (const setting of profile.settings || []) {
      add(id, setting.key, setting.value,
        duplicateReviews(profile.settings || [], item => item.key, setting));
    }
  }

  const md = "| Scope | Key | Value | Review |\n|---|---|---|---|\n" + rows.join("\n") + "\n";
  await fs.writeText("mule-pom-report.md", md);
  return { properties: properties.length, profiles: profiles.length };
}
