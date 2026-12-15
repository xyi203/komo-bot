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
  SessionModel,
  SessionSummary,
  SetSessionModelRequest,
  SubmitRunRequest,
  SubmitRunResponse,
  SuggestionActReply,
  UploadAttachmentResponse,
} from "@komo/protocol";
import { get, post, put, request } from "./http";
import type { SessionSearchHit, SessionTree } from "./types";

// 读
export const fetchModels = () => get<ModelsResponse>("/v1/models");
export const fetchInterventions = () => get<InterventionListResponse>("/v1/interventions");
// 老 Gateway（不认 `last`）的退路：从头往后翻完，页取大，每多一页就多一个串行往返（经 Tunnel 一次约 0.5 s）。
export const fetchEventPage = (session: string, from: number, signal?: AbortSignal) =>
  get<EventPage>(`/v1/sessions/${enc(session)}/events`, { from, limit: 10_000, lean: true }, signal);
/** 尾部一页约多少条事件（Gateway 往前补到每轮的开头，实际会多一些）：长主对话约二十轮。 */
export const EVENT_TAIL = 300;
/** 正文的尾部一页（`?last=`）：最新的若干条，一轮不切开；给了 `before` 就是它之前的。回的页带 `older`。 */
export const fetchEventTail = (session: string, before?: number, signal?: AbortSignal) =>
  get<EventPage>(`/v1/sessions/${enc(session)}/events`, { last: EVENT_TAIL, before, lean: true }, signal);
/** 一条完整事件（不瘦身）：lean 页里截短、去掉的正文（`data.lean_cut`）展开时按需取。`event` 是 `evt-<seq>` 或 seq。 */
export const fetchEvent = (session: string, event: string) =>
  get<EventPage["events"][number]>(`/v1/sessions/${enc(session)}/events/${enc(event)}`);
export const fetchSessionSummary = (session: string) => get<SessionSummary>(`/v1/sessions/${enc(session)}`);
export const fetchTree = (session: string) => get<SessionTree>(`/v1/sessions/${enc(session)}/tree`);
export const fetchSessionChanges = (session: string) => get<SessionChanges>(`/v1/sessions/${enc(session)}/changes`);
export const fetchRunChanges = (run: string) => get<RunChanges>(`/v1/runs/${enc(run)}/changes`);
/** 跨会话找回（标题与正文）：空白分开的几个词要在同一条消息里都出现。 */
export const searchSessions = (q: string, limit: number, signal?: AbortSignal) =>
  get<{ hits: SessionSearchHit[] }>("/v1/session-search", { q, limit }, signal);
export const fetchRunDiff = (run: string, index: number) => get<FileDiff>(`/v1/runs/${enc(run)}/changes/${index}`);

// 写
/** 这个会话下一轮用的模型与 effort（输入框的模型胶囊）。 */
export const fetchSessionModel = (session: string) => get<SessionModel>(`/v1/sessions/${enc(session)}/model`);
/** 改这个会话用的模型 / effort：给了才改，空串 = 回到 bot 的设置；下一轮起生效（在跑的这一轮不变）。 */
export const putSessionModel = (session: string, body: SetSessionModelRequest) => put<SessionModel>(`/v1/sessions/${enc(session)}/model`, body);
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
