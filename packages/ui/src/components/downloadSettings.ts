export function downloadSettings(json: string, target: "client" | "host"): void {
  const url = URL.createObjectURL(new Blob([json], { type: "application/json" }));
  try {
    const link = document.createElement("a");
    link.href = url;
    link.download = `prismlink-${target}-settings.json`;
    link.click();
  } finally {
    // Let the browser start reading the blob before revoking it.
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
}
