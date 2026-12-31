import type React from "react";
import { apiClient, resolveBlobUrl } from "@/lib/apiClient";

export function extractPastedImageFile(e: React.ClipboardEvent): File | null {
  const items = e.clipboardData?.items;
  if (!items) return null;
  for (let i = 0; i < items.length; i += 1) {
    const it = items[i];
    if (it.kind === "file" && it.type.startsWith("image/")) {
      const file = it.getAsFile();
      if (file) return file;
    }
  }
  return null;
}

export async function uploadImageAsMarkdown(
  projectId: string,
  file: File
): Promise<string> {
  const ext = file.name?.includes(".")
    ? ""
    : `.${(file.type.split("/")[1] || "png").replace(/[^a-z0-9]/gi, "")}`;
  const cleanName = (file.name || `screenshot-${Date.now()}${ext}`).replace(/[[\]()]/g, "_");
  const res = await apiClient.uploadDriveFile(
    projectId,
    file,
    cleanName,
    null,
    "Markdown 内嵌截图"
  );
  const sha = res.version.blobSha256;
  const url = resolveBlobUrl(sha);
  return `![${cleanName}](${url})`;
}
