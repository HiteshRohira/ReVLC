import fs from "node:fs";

const config = {
  key: process.env.REVLC_POSTHOG_KEY || "",
  host: process.env.REVLC_POSTHOG_HOST || "",
};

fs.writeFileSync("analytics-config.js", `window.__REVLC_ANALYTICS__ = ${JSON.stringify(config)};\n`);
