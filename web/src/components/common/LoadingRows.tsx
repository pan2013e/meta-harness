export function LoadingRows({ label, rows = 3 }: { label: string; rows?: number }) {
  return <div role="status" aria-label={label} className="loading-rows space-y-3 py-2">
    {Array.from({ length: rows }, (_, i) => <div key={i} aria-hidden="true"
      className="h-2.5 rounded-sm bg-line" style={{ width: ["76%", "51%", "65%"][i % 3] }} />)}
  </div>;
}
