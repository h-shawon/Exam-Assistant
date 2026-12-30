// Serves the sandbox quiz page and collects its telemetry.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));

export async function startSandbox() {
  const quiz = await readFile(join(here, "quiz.html"));
  const logs = [];
  const server = createServer(async (req, res) => {
    if (req.method === "GET" && (req.url === "/" || req.url.startsWith("/quiz"))) {
      res.setHeader("content-type", "text/html; charset=utf-8");
      res.end(quiz);
      return;
    }
    if (req.method === "POST" && req.url === "/api/telemetry") {
      let body = "";
      for await (const part of req) body += part;
      try {
        logs.push(JSON.parse(body));
      } catch {
        // Ignore malformed telemetry so one bad request cannot stop the lab.
      }
      res.statusCode = 204;
      res.end();
      return;
    }
    if (req.method === "GET" && req.url === "/api/log") {
      res.setHeader("content-type", "application/json");
      res.end(JSON.stringify(logs));
      return;
    }
    res.statusCode = 404;
    res.end("not found");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const port = server.address().port;
  return {
    url: `http://127.0.0.1:${port}/quiz`,
    logs,
    close: () => new Promise((done) => server.close(done)),
  };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const sandbox = await startSandbox();
  console.log(`Sandbox quiz: ${sandbox.url}`);
}
