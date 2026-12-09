import { Clipboard, Download, Link, ZoomIn } from "lucide-react";
import { lazy, Suspense, useRef, useState, type ComponentProps } from "react";
import { contextMenuLocation, useContextMenu } from "./ContextMenu";
import { copyAddress } from "./LinkContextMenu";
import { useLongPress } from "./useLongPress";

import { canCopyImage, copyImage } from "./imageClipboard";

const ImageViewer = lazy(() => import("./ImageViewer").then(module => ({ default: module.ImageViewer })));

export interface ViewerImage { src: string; preview?: string; name: string; bytes?: number }

export function InlineImage({ images, index = 0, className, ...props }: Pick<ComponentProps<"img">, "onError" | "loading"> & {
  images: readonly ViewerImage[]; index?: number; className?: string;
}) {
  const [open, setOpen] = useState(false);
  const opener = useRef<HTMLButtonElement>(null);
  const { contextMenu, openMenu } = useContextMenu("Image actions");
  const image = images[index];
  const showMenu = (location: Parameters<typeof openMenu>[0]) => {
    openMenu(location, [
      { label: "View image", icon: ZoomIn, action: () => setOpen(true) },
      { label: "Copy image", icon: Clipboard, disabled: !canCopyImage(), action: () => copyImage(image.src) },
      { label: "Download", icon: Download, href: image.src, download: image.name },
      { label: "Copy image address", icon: Link, action: () => copyAddress(new URL(image.src, location.anchor.baseURI).href, "Image address copied.") },
    ]);
  };
  const hold = useLongPress(showMenu);
  return <>
    <button ref={opener} type="button" aria-label={`View image: ${image.name}`}
      className="inline-flex max-w-full cursor-zoom-in rounded-md align-middle hover:ring-1 hover:ring-brand"
      {...hold} onContextMenu={event => {
        event.preventDefault(); event.stopPropagation(); showMenu(contextMenuLocation(event.nativeEvent, event.currentTarget));
      }} onClick={() => setOpen(true)}>
      <img {...props} src={image.preview ?? image.src} alt={image.name} referrerPolicy="no-referrer" className={className} />
    </button>
    {contextMenu}
    {open && <Suspense fallback={null}><ImageViewer images={images} startIndex={index} onClose={() => { setOpen(false); requestAnimationFrame(() => opener.current?.focus()); }} /></Suspense>}
  </>;
}
