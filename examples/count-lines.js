async function main() {
  const input = await fs.readText("notes.txt");
  const count = input.split(/\r\n?|\n/).filter(line => line.trim().length > 0).length;
  const title = await io.ask("报告标题");
  await fs.writeText("report.txt", title + "\n非空行数：" + count + "\n");
  return {title, count};
}
