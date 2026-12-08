import { useState } from "react";
import { localizedFetch } from "../shared/api/api";
import { commonText as t } from "../shared/i18n/i18n";
import type { ListConfig } from "../shared/resources/types";
import { Button } from "../shared/ui/button";
import { FilePreviewDialog } from "../features/files/file-preview";
import type { FileBrowserNode } from "../features/files/file-browser-model";
import { ResourceTable } from "./resources/ResourceTable";
import { href } from "./router";

/** `origin`: the file library and attachments, a conversation, a workflow, or a build artifact. */
export type FileRow={id:string;workspace_id:string;workspace:string;name:string;sha256:string;mime:string;size:number;created_at:number;kind:"asset"|"artifact";origin?:"collaboration"|"conversation"|"workflow"|"artifact"|undefined;conversation_id?:string|null|undefined;workflow_id:string|null;run_id:string|null};
const text=(key:string)=>t(`resource-domain:monitor.${key}`);
export function fileSource(row: FileRow) {
  if (row.origin === "collaboration") return href({workspace:row.workspace_id,group:"collaboration",item:"files",mode:"list"},{view:"files"});
  if (row.origin === "conversation" && row.conversation_id) return href({workspace:row.workspace_id,group:"conversations",item:"conversations",id:row.conversation_id,mode:"view"},{});
  if (row.kind === "artifact" && row.run_id) return href({workspace:row.workspace_id,group:"workflow",item:"runs",id:row.run_id,mode:"view"},{});
  if (row.kind === "asset" && row.workflow_id) return href({workspace:row.workspace_id,group:"workflow",item:"workflows",id:row.workflow_id,mode:"view"},row.run_id ? {execution:row.run_id} : {});
  return null;
}
/** The catalog row as a file the file library's preview understands. */
function previewNode(row: FileRow): FileBrowserNode {
  const extension = /\.([^./\\]+)$/.exec(row.name)?.[1]?.toLowerCase();
  return { id: row.id, name: row.name, kind: "file", size: row.size, detectedType: row.mime, extension, revision: 1 };
}

/** Reads at most `maxBytes`, like the file library's previews. */
async function loadPreview(url: string, maxBytes: number, signal: AbortSignal) {
  const response = await localizedFetch(url, { credentials: "same-origin", signal, headers: { "X-Ferry-Request": "1" } });
  if (!response.ok) throw new Error(`http_${response.status}`);
  const length = Number(response.headers.get("content-length") ?? 0);
  if (length > maxBytes) throw new Error("file_preview_too_large");
  const blob = await response.blob();
  if (blob.size > maxBytes) throw new Error("file_preview_too_large");
  return blob;
}

export function FileActions({row}:{row:FileRow}) {
  const url = row.kind === "asset" ? `/api/platform/monitor/files/catalog/${row.id}/content` : `/api/workspaces/${row.workspace_id}/pipeline-artifacts/${row.id}/content`;
  const source = fileSource(row);
  const [previewing, setPreviewing] = useState(false);
  return <div className="flex flex-wrap items-center gap-3">
    <Button variant="link" size="sm" className="h-auto px-0" onClick={() => setPreviewing(true)}>{text("filePreview")}</Button>
    {previewing && <FilePreviewDialog node={previewNode(row)} loadFile={(_, maxBytes, signal) => loadPreview(url, maxBytes, signal)} onDownload={() => { const a = document.createElement("a"); a.href = url; a.download = row.name; a.click(); }} onClose={() => setPreviewing(false)} />}
    <a className="text-sm text-primary underline" href={url} download={row.name}>{t("workflow-domain:downloadFile")}</a>
    {source ? <a className="text-sm text-primary underline" href={source} target="_blank" rel="noopener noreferrer">{text("openSource")}</a> : <span className="text-sm text-muted-foreground">{text("fileSourceUnavailable")}</span>}
  </div>;
}
const config:ListConfig<FileRow>={
  resource:"platform-files",endpoint:"/platform/monitor/files/catalog",queryPrefix:"file_catalog",rowKey:row=>`${row.kind}:${row.id}`,
  filters:[{key:"q",label:"Search files",labelKey:"resource-domain:monitor.fileSearch",type:"text"},{key:"kind",label:"Type",labelKey:"resource-domain:monitor.kind",type:"select",options:[{value:"asset",label:"Content file",labelKey:"resource-domain:monitor.contentFiles"},{value:"artifact",label:"Build artifact",labelKey:"resource-domain:monitor.artifacts"}]}],
  toolbar:{create:false,import:false,export:false},
  columns:[
    {key:"name",label:"File / content identifier",labelKey:"resource-domain:monitor.fileName",render:row=><span className="block max-w-72 whitespace-normal break-all">{row.name}</span>},
    {key:"workspace",label:"Workspace",labelKey:"resource-domain:platform.workspaces"},
    {key:"kind",label:"Kind",labelKey:"resource-domain:monitor.kind",render:row=>text(row.kind==="asset"?row.origin==="collaboration"?"originCollaboration":row.origin==="conversation"?"originConversation":"contentFiles":"artifacts")},
    {key:"mime",label:"MIME",labelKey:"resource-domain:monitor.mime"},
    {key:"size",label:"Size",labelKey:"resource-domain:monitor.bytes",render:row=>`${(row.size/1024).toLocaleString(undefined,{maximumFractionDigits:1})} KiB`},
    {key:"created_at",label:"Created at",labelKey:"resource-domain:monitor.created_at",render:row=>new Date(row.created_at).toLocaleString()},
    {key:"actions",label:"Actions",labelKey:"common-domain:table.actions",render:row=><FileActions row={row}/>},
  ],
};
export function PlatformFileCatalog(){return <div className="flex min-h-0 flex-1 flex-col gap-4"><p className="text-sm text-muted-foreground">{text("catalogHelp")}</p><ResourceTable config={config} workspace="_platform" permissions={new Set()}/></div>;}
