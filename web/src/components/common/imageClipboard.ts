import { notifyInApp, reportInAppError } from "../../inAppNotifications";

export function canCopyImage() {
  return typeof ClipboardItem !== "undefined" && !!navigator.clipboard?.write;
}

export function copyImage(src: string) {
  const png = (async () => {
    const response = await fetch(src);
    if (!response.ok) throw new Error("Could not read the image.");
    const image = await createImageBitmap(await response.blob());
    try {
      const canvas = document.createElement("canvas");
      canvas.width = image.width;
      canvas.height = image.height;
      canvas.getContext("2d")?.drawImage(image, 0, 0);
      return await new Promise<Blob>((resolve, reject) => canvas.toBlob(value => value ? resolve(value) : reject(new Error("Could not copy the image."))));
    } finally { image.close(); }
  })();
  void navigator.clipboard.write([new ClipboardItem({ "image/png": png })]).then(() => notifyInApp("Image copied.", "success")).catch(reportInAppError);
}
