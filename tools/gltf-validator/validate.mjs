// Validates one .gltf/.glb file with the Khronos glTF validator and prints a JSON summary:
// {"errors": n, "warnings": n, "messages": [{"severity", "code", "message", "pointer"}]}.
// Messages are errors and warnings only. External resources resolve next to the file.
//
// Usage: node tools/gltf-validator/validate.mjs <file>

import { readFile } from "node:fs/promises";
import path from "node:path";
import validator from "gltf-validator";

const file = process.argv[2];
const directory = path.dirname(file);
const report = await validator.validateBytes(new Uint8Array(await readFile(file)), {
  uri: path.basename(file),
  maxIssues: 0,
  externalResourceFunction: async (uri) =>
    new Uint8Array(await readFile(path.join(directory, decodeURIComponent(uri)))),
});
const severities = ["error", "warning", "info", "hint"];
console.log(
  JSON.stringify({
    errors: report.issues.numErrors,
    warnings: report.issues.numWarnings,
    messages: report.issues.messages
      .filter((m) => m.severity <= 1)
      .map((m) => ({ severity: severities[m.severity], code: m.code, message: m.message, pointer: m.pointer })),
  }),
);
