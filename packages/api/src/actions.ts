import type {
  CancelRunResponse,
  InterventionAnswerRequest,
  InterventionAnswerResponse,
  InterventionListResponse,
  EventPage,
  FileDiff,
  ForkSessionResponse,
  ModelsResponse,
  RunChanges,
  SessionChanges,
  SessionSummary,
  SubmitRunRequest,
  SubmitRunResponse,
  SuggestionActReply,
  UploadAttachmentResponse,
} from "@komo/protocol";
import { get, post, request } from "./http";
import type { SessionSearchHit, SessionTree } from "./types";

// 读
export const fetchModels = () => get<ModelsResponse>("/v1/models");
export const fetchInterventions = () => get<InterventionListResponse>("/v1/interventions");
// 正文要整段历史，页取大：每多一页就多一个串行往返（经 Tunnel 一次约 0.5 s），而 Gateway 每页都把 `from` 之后的全读一遍再截断。
export const fetchEventPage = (session: string, from: number, signal?: AbortSignal) =>
  get<EventPage>(`/v1/sessions/${enc(session)}/events`, { from, limit: 10_000, lean: true }, signal);
export const fetchTree = (session: string) => get<SessionTree>(`/v1/sessions/${enc(session)}/tree`);
export const fetchSessionChanges = (session: string) => get<SessionChanges>(`/v1/sessions/${enc(session)}/changes`);
export const fetchRunChanges = (run: string) => get<RunChanges>(`/v1/runs/${enc(run)}/changes`);
/** 跨会话找回（标题与正文）：空白分开的几个词要在同一条消息里都出现。 */
export const searchSessions = (q: string, limit: number, signal?: AbortSignal) =>
  get<{ hits: SessionSearchHit[] }>("/v1/session-search", { q, limit }, signal);
export const fetchRunDiff = (run: string, index: number) => get<FileDiff>(`/v1/runs/${enc(run)}/changes/${index}`);

// 写
export const submitRun = (session: string, body: SubmitRunRequest) =>
  post<SubmitRunResponse>(`/v1/sessions/${enc(session)}/runs`, body);
/** 存一个附件（粘贴、拖入或选的图片与文件），回执里的 `note` 拼在正文前面一起提交（Gateway 不认识附件）。 */
export const uploadAttachment = (file: Blob, name?: string, signal?: AbortSignal) =>
  request<UploadAttachmentResponse>("POST", "/v1/attachments", { raw: file, query: { name }, signal });
/** 答复一条待处理；同一请求键重发返回原结论。 */
export const answerIntervention = (handle: string, body: InterventionAnswerRequest) =>
  post<InterventionAnswerResponse>(`/v1/interventions/${enc(handle)}/answer`, body);
export const cancelRun = (run: string) => post<CancelRunResponse>(`/v1/runs/${enc(run)}/cancel`);
export const acceptSuggestion = (id: string) => post<SuggestionActReply>(`/v1/suggestions/${enc(id)}/accept`);
export const dismissSuggestion = (id: string) => post<SuggestionActReply>(`/v1/suggestions/${enc(id)}/dismiss`);

const enc = encodeURIComponent;
