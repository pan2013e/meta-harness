export type AppearancePlatform = "windows" | "macos" | "linux" | "ios" | "android";

type PlatformNavigator = Pick<Navigator, "userAgent" | "platform" | "maxTouchPoints"> & {
  userAgentData?: { platform?: string };
};

export function appearancePlatform(navigator: PlatformNavigator): AppearancePlatform | undefined {
  const { userAgent, platform, maxTouchPoints, userAgentData } = navigator;
  if (/iPad|iPhone|iPod/i.test(userAgent) || (platform === "MacIntel" && maxTouchPoints > 1)) return "ios";
  const identity = `${userAgentData?.platform ?? ""} ${platform} ${userAgent}`;
  if (/Android/i.test(identity)) return "android";
  if (/Windows|Win32|Win64/i.test(identity)) return "windows";
  if (/Macintosh|MacIntel|macOS|Mac OS/i.test(identity)) return "macos";
  if (/Linux|X11/i.test(identity)) return "linux";
}

export function notificationDeviceLabel() {
  const ua = navigator.userAgent;
  const platform = appearancePlatform(navigator);
  const browser = /Edg(e|A|iOS)?\//.test(ua) ? "Edge" : /Firefox|FxiOS/.test(ua) ? "Firefox"
    : /Chrome|CriOS/.test(ua) ? "Chrome" : /Safari/.test(ua) ? "Safari" : "Browser";
  const platforms = { windows: "Windows", macos: "macOS", linux: "Linux", ios: "iOS", android: "Android" };
  return platform ? browser + " on " + platforms[platform] : browser;
}
