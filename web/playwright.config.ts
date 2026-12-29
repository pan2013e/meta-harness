import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: "./e2e",
  testIgnore: "**/ios-safe-area.spec.ts",
  forbidOnly: !!process.env.CI,
  fullyParallel: true,
  workers: process.env.GITHUB_ACTIONS === "true" && process.platform === "win32" ? 1 : 2,
  reporter: process.env.GITHUB_ACTIONS ? [["github"], ["list"]] : "list",
  use: {
    locale: "en-US",
    screenshot: "only-on-failure",
    trace: "retain-on-failure",
  },
  projects: [
    { name: "desktop-chromium", use: devices["Desktop Chrome"] },
    { name: "desktop-firefox", use: devices["Desktop Firefox"] },
    { name: "desktop-webkit", use: devices["Desktop Safari"] },
    { name: "android-chromium", use: devices["Pixel 7"] },
    { name: "ios-webkit", testIgnore: [], use: devices["iPhone 15"] },
  ],
});
