import { defineConfig } from "@playwright/test";
import base from "./playwright.config";

// Opt-in: legacy editor suite from the Python backend. It is not runnable
// against the current Rust backend, which has no frame-editor routes.
export default defineConfig(base, {
  testMatch: "local-workflow.spec.ts",
  testIgnore: [],
  timeout: 180_000,
  expect: { timeout: 15_000 },
  workers: 1,
  use: { locale: "en-US", video: "off" },
});
