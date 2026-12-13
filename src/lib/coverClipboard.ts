export async function blobToByteArray(blob: Blob): Promise<number[]> {
  if (typeof blob.arrayBuffer === "function") {
    const buffer = await blob.arrayBuffer();
    return Array.from(new Uint8Array(buffer));
  }
  return await new Promise<number[]>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      if (reader.result instanceof ArrayBuffer) {
        resolve(Array.from(new Uint8Array(reader.result)));
      } else {
        resolve([]);
      }
    };
    reader.onerror = () => reject(reader.error ?? new Error("无法读取图片数据"));
    reader.readAsArrayBuffer(blob);
  });
}

export async function readClipboardImageBytes(): Promise<number[] | null> {
  if (
    typeof navigator === "undefined" ||
    !navigator.clipboard ||
    typeof navigator.clipboard.read !== "function"
  ) {
    return null;
  }
  const items = await navigator.clipboard.read();
  for (const item of items) {
    const imageType = item.types.find((type) =>
      type.toLowerCase().startsWith("image/"),
    );
    if (imageType) {
      const blob = await item.getType(imageType);
      const bytes = await blobToByteArray(blob);
      if (bytes.length > 0) {
        return bytes;
      }
    }
  }
  return null;
}

export async function readPasteEventImageBytes(
  clipboardData: DataTransfer | null | undefined,
): Promise<number[] | null> {
  if (!clipboardData) {
    return null;
  }
  const items = clipboardData.items;
  if (items && items.length > 0) {
    for (let i = 0; i < items.length; i += 1) {
      const item = items[i];
      if (item.type && item.type.toLowerCase().startsWith("image/")) {
        const file = item.getAsFile();
        if (file) {
          const bytes = await blobToByteArray(file);
          if (bytes.length > 0) {
            return bytes;
          }
        }
      }
    }
  }
  const files = clipboardData.files;
  if (files && files.length > 0) {
    for (let i = 0; i < files.length; i += 1) {
      const file = files[i];
      if (file.type && file.type.toLowerCase().startsWith("image/")) {
        const bytes = await blobToByteArray(file);
        if (bytes.length > 0) {
          return bytes;
        }
      }
    }
  }
  return null;
}
