<script lang="ts">
  import { untrack } from "svelte";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import TotpRing from "@1e9pw/ui-shared/components/TotpRing.svelte";
  import {
    KNOWN_FIELD_KINDS,
    buildPwReference,
    confirmMethodLabel,
    fieldKindLabel,
    formatBytes,
    formatTimeShort,
    isSecretFieldKind,
    NOTES_FIELD_ID,
    templateDisplayName,
    type FieldChange,
    type FieldKind,
    type GroupSummary,
    type HistoryEntry,
    type ItemDetail,
    type LogEntry,
    type Request,
    type Response,
    type Sensitivity,
    type SharedGroupStatus,
    type ShareGroup,
    type Template,
    type TotpValue
  } from "@1e9pw/ui-shared";
  import type { DesktopBridge } from "../lib/transport";
  import {
    canChangeSensitivityTo,
    canToggleAiReadableTo,
    describeMoveNotice,
    groupAccess,
    shareRoleLabel
  } from "../lib/sharing";
  import { UPDATE_EDIT_BLOCKED_MSG } from "../lib/update";

  interface Props {
    bridge: DesktopBridge;
    itemId: string | null;
    initialGroupId?: string | null;
    initialTemplateId?: string;
    /** 每次点“新建”加一，用来重新初始化新建草稿 */
    draftKey?: number;
    /** 更新安装进行中时禁止进入编辑或改动条目 */
    editingBlocked?: boolean;
    /** 有没有未保存的输入（给 App 判断再次新建时要不要确认） */
    dirty?: boolean;
    groups: GroupSummary[];
    ownedShares?: Record<string, ShareGroup>;
    sharedStatuses?: Record<string, SharedGroupStatus>;
    templates: Template[];
    onBack: () => void;
    /** 保存成功。origin 是提交时的条目 ID 和新建序号，App 用它核对保存的是否还是当前这份 */
    onSaved: (newItemId: string, origin: { itemId: string | null; draftKey: number }) => void;
    /** 程序内确认框（不用浏览器原生对话框） */
    askConfirm: (opts: {
      title: string;
      message: string;
      confirmLabel: string;
      cancelLabel?: string;
      danger?: boolean;
    }) => Promise<boolean>;
    onTrashed: () => void;
    onToast: (msg: string, countdownSecs?: number) => void;
  }

  let {
    bridge,
    itemId,
    initialGroupId = null,
    initialTemplateId = "login",
    draftKey = 0,
    editingBlocked = false,
    dirty = $bindable(false),
    groups,
    ownedShares = {},
    sharedStatuses = {},
    templates,
    onBack,
    onSaved,
    askConfirm,
    onTrashed,
    onToast
  }: Props = $props();

  interface EditableFieldRow {
    id: string | null; // null = 新增字段
    label: string;
    kind: FieldKind;
    value: string;
    dirtyValue: boolean;
    removed?: boolean;
  }

  let loading = $state(false);
  let saving = $state(false);
  let detail = $state<ItemDetail | null>(null);
  let revealedMap = $state<Record<string, string>>({});
  let visibleSecrets = $state<Record<string, boolean>>({});
  let totpData = $state<TotpValue | null>(null);
  const firstTotpFieldId = $derived(detail?.fields.find((f) => f.kind === "totp")?.id);
  const totpFieldCount = $derived(detail?.fields.filter((f) => f.kind === "totp").length ?? 0);
  let historyOpen = $state(false);
  let historyEntries = $state<HistoryEntry[]>([]);
  let itemLogs = $state<LogEntry[]>([]);

  let editing = $state(false);
  let editTitle = $state("");
  let editGroupId = $state("");
  let editTemplate = $state("login");
  let editUrlsText = $state("");
  let editTagsText = $state("");
  let editNotes = $state("");
  // 备注按机密处理（接口说明第 60 条）：详情页默认不显示；高敏感条目的 get_item 不带备注，
  // 只能经 reveal 的伪字段 notes 取值。notesKnown = 前端是否确实拿到了当前备注原文。
  let notesPlain = $state<string | null>(null);
  let notesVisible = $state(false);
  let notesOriginal = $state("");
  let notesKnownForEdit = $state(false);
  let editSensitivity = $state<Sensitivity>("normal");
  // 新建时用户自己选过敏感度才发给 agent；没选过就不发，由 agent 按模板和分组算默认值
  let sensitivityChosen = $state(false);
  // 已经为哪一次“新建”初始化过草稿（分组和模板都到了才初始化）
  let initializedDraftKey: number | null = null;
  let editAiReadable = $state(false);
  let editFields = $state<EditableFieldRow[]>([]);
  let removedAttachmentIds = $state<string[]>([]);

  // 附件手动路径兜底输入（浏览器无原生对话框模式）
  let showAttachInput = $state(false);
  let manualAttachPath = $state("");
  let moveIncompleteNotice = $state<string | null>(null);
  // 未完成移动的目标分组：用来「继续完成移动」；放弃移动则把目标设回原分组（agent 会保留两份并清标记）
  let moveIncompleteTarget = $state<string | null>(null);
  let resolvingMove = $state(false);

  const isNew = $derived(itemId === null);

  function accessForGroup(groupId: string | undefined) {
    const g = groups.find((x) => x.id === groupId);
    return groupAccess(g, groupId ? ownedShares[groupId] : undefined, groupId ? sharedStatuses[groupId] : undefined);
  }

  const currentGroupId = $derived(editing ? editGroupId : detail?.group_id);
  const currentGroup = $derived(groups.find((g) => g.id === currentGroupId));
  const currentAccess = $derived(accessForGroup(currentGroupId));
  const itemEditDisabled = $derived(editingBlocked || !currentAccess.canEditItems);
  const itemEditDisabledReason = $derived(
    editingBlocked ? UPDATE_EDIT_BLOCKED_MSG : (currentAccess.readOnlyReason ?? undefined)
  );
  const moveNotice = $derived.by(() => {
    if (!editing || isNew || !detail || editGroupId === detail.group_id) return null;
    const fromG = groups.find((g) => g.id === detail!.group_id);
    const toG = groups.find((g) => g.id === editGroupId);
    return describeMoveNotice(fromG, toG, ownedShares);
  });

  function defaultSensitivity(tplId: string, grpId: string): Sensitivity {
    const tpl = templates.find((t) => t.id === tplId);
    const grp = groups.find((g) => g.id === grpId);
    return tpl?.sensitivity ?? grp?.default_sensitivity ?? "normal";
  }

  function initNewDraft(tplId: string, grpId: string) {
    const requested = groups.find((g) => g.id === grpId);
    const grp =
      (requested && accessForGroup(requested.id).canEditItems ? requested : undefined) ??
      groups.find((g) => accessForGroup(g.id).canEditItems) ??
      groups[0];
    const tpl = templates.find((t) => t.id === tplId) ?? templates[0];
    sensitivityChosen = false;
    moveIncompleteNotice = null;
    editGroupId = grp?.id ?? "";
    editTemplate = tpl?.id ?? "login";
    editTitle = "";
    editUrlsText = "";
    editTagsText = "";
    editNotes = "";
    editSensitivity = tpl?.sensitivity ?? grp?.default_sensitivity ?? "normal";
    editAiReadable = false;
    removedAttachmentIds = [];
    editFields = (tpl?.fields ?? []).map((tf) => ({
      id: null,
      label: tf.label,
      kind: tf.kind,
      value: "",
      dirtyValue: true
    }));
    editing = true;
    markBaseline();
  }

  async function loadExistingItem(id: string) {
    loading = true;
    revealedMap = {};
    visibleSecrets = {};
    totpData = null;
    notesPlain = null;
    notesVisible = false;
    moveIncompleteNotice = null;
    moveIncompleteTarget = null;
    try {
      const res = await bridge.request({ type: "get_item", item_id: id });
      if (res.type !== "item") {
        onToast(res.type === "error" ? res.message : "读取条目详情失败");
        return;
      }
      detail = res;

      // 普通敏感度条目不会弹确认框，可自动取回非机密文本字段（如账号、主机名）便于直接展示
      if (res.sensitivity === "normal") {
        const plainIds = res.fields.filter((f) => !isSecretFieldKind(f.kind)).map((f) => f.id);
        if (plainIds.length > 0) {
          const rev = await bridge.request({
            type: "reveal",
            item_id: id,
            field_ids: plainIds,
            purpose: "display"
          });
          if (rev.type === "revealed") {
            const next: Record<string, string> = {};
            for (const rf of rev.fields) next[rf.field_id] = rf.value;
            revealedMap = next;
          }
        }
      }

      // 高敏感条目的验证码每次读取都要本机确认，不能打开详情就自动取、每 30 秒再取
      if (res.has_totp && res.sensitivity === "normal") {
        await refreshTotp(id);
      }

      const [histRes, logRes] = await Promise.all([
        bridge.request({ type: "history", item_id: id }),
        bridge.request({ type: "log", item_id: id, limit: 5 })
      ]);
      if (histRes.type === "history") historyEntries = histRes.versions;
      if (logRes.type === "log") itemLogs = logRes.entries;
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    } finally {
      loading = false;
    }
  }

  async function refreshTotp(id: string) {
    try {
      const res = await bridge.request({ type: "totp", target: { item_id: id } });
      if (res.type === "totp") {
        totpData = res;
      } else if (res.type === "denied" || res.type === "error") {
        onToast(res.message);
      }
    } catch {
      // ignore totp refresh failure
    }
  }

  // 只在打开的条目（或新建入口）变化时初始化；分组、模板列表被刷新时不能重置正在填的草稿。
  // 新建时要等分组和模板都到了才初始化（否则没有默认分组、敏感度和模板字段），到了之后只初始化一次。
  const listsReady = $derived(groups.length > 0 && templates.length > 0);

  // 未保存判断：和初始化（新建 / 进入编辑）时的表单快照比较。
  // 覆盖标题、分组、模板、网址、标签、备注、敏感度、AI 可读、字段增删和字段名 / 类型 / 值、移除附件。
  interface FormSnapshot {
    title: string;
    group: string;
    template: string;
    urls: string;
    tags: string;
    notes: string;
    sensitivity: Sensitivity;
    ai: boolean;
    fields: { id: string | null; label: string; kind: FieldKind; value: string; removed: boolean }[];
    removedAttachments: string[];
  }
  let formBaseline = $state<string | null>(null);

  function snapshotForm(): string {
    const snap: FormSnapshot = {
      title: editTitle,
      group: editGroupId,
      template: editTemplate,
      urls: editUrlsText,
      tags: editTagsText,
      notes: editNotes,
      sensitivity: editSensitivity,
      ai: editAiReadable,
      fields: editFields.map((f) => ({
        id: f.id,
        label: f.label,
        kind: f.kind,
        value: f.value,
        removed: Boolean(f.removed)
      })),
      removedAttachments: [...removedAttachmentIds]
    };
    return JSON.stringify(snap);
  }

  function markBaseline() {
    formBaseline = snapshotForm();
  }

  $effect(() => {
    dirty = editing && formBaseline !== null && snapshotForm() !== formBaseline;
  });
  $effect(() => {
    const currentId = itemId;
    const key = draftKey;
    const ready = listsReady;
    untrack(() => {
      if (currentId === null) {
        if (!ready || initializedDraftKey === key) return;
        initializedDraftKey = key;
        detail = null;
        initNewDraft(initialTemplateId, initialGroupId ?? groups[0]?.id ?? "");
      } else {
        initializedDraftKey = null;
        editing = false;
        historyOpen = false;
        void loadExistingItem(currentId);
      }
    });
  });

  // TOTP 秒级倒计时推进
  $effect(() => {
    if (!totpData || !detail) return;
    const targetId = detail.id;
    const timer = setInterval(() => {
      if (!totpData) return;
      if (totpData.remaining_secs <= 1) {
        if (detail?.sensitivity === "normal") {
          void refreshTotp(targetId);
        } else {
          // 高敏感：过期后不自动重新读取（否则每个周期都会弹确认框），改为再次手动获取
          totpData = null;
        }
      } else {
        totpData = { ...totpData, remaining_secs: totpData.remaining_secs - 1 };
      }
    }, 1000);
    return () => clearInterval(timer);
  });

  function enterEditMode() {
    if (editingBlocked) {
      onToast(UPDATE_EDIT_BLOCKED_MSG);
      return;
    }
    if (!currentAccess.canEditItems) {
      onToast(currentAccess.readOnlyReason ?? "当前分组禁止编辑");
      return;
    }
    if (!detail) return;
    editTitle = detail.title;
    editGroupId = detail.group_id;
    editTemplate = detail.template;
    editUrlsText = detail.urls.join("\n");
    editTagsText = detail.tags.join(", ");
    const known = knownNotes();
    notesKnownForEdit = known !== null;
    notesOriginal = known ?? "";
    editNotes = known ?? "";
    editSensitivity = detail.sensitivity;
    editAiReadable = detail.ai_readable;
    removedAttachmentIds = [];
    editFields = detail.fields.map((f) => ({
      id: f.id,
      label: f.label,
      kind: f.kind,
      value: revealedMap[f.id] ?? "",
      dirtyValue: false
    }));
    editing = true;
    markBaseline();
  }

  /** 前端确实持有的当前备注原文：普通条目来自 get_item，高敏感条目只有 reveal 过才有。 */
  function knownNotes(): string | null {
    if (!detail) return null;
    if (notesPlain !== null) return notesPlain;
    if (detail.sensitivity === "normal") return detail.notes;
    return null;
  }

  async function fetchNotes(): Promise<string | null> {
    if (!detail) return null;
    const known = knownNotes();
    if (known !== null) return known;
    try {
      const res = await bridge.request({
        type: "reveal",
        item_id: detail.id,
        field_ids: [NOTES_FIELD_ID],
        purpose: "display"
      });
      if (res.type === "revealed") {
        return res.fields.find((f) => f.field_id === NOTES_FIELD_ID)?.value ?? "";
      }
      if (res.type === "denied" || res.type === "error") onToast(res.message);
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    }
    return null;
  }

  async function handleToggleNotes() {
    if (notesVisible) {
      notesVisible = false;
      // 隐藏后丢掉明文（普通条目的备注仍在详情数据里，高敏感的只在 reveal 结果里）
      notesPlain = null;
      return;
    }
    const v = await fetchNotes();
    if (v !== null) {
      notesPlain = v;
      notesVisible = true;
    }
  }

  async function handleUnlockNotesForEdit() {
    const v = await fetchNotes();
    if (v !== null) {
      notesPlain = v;
      notesOriginal = v;
      // 读到的原备注算作基准值；读之前已在别处改动的内容不受影响
      if (formBaseline) {
        const base = JSON.parse(formBaseline) as FormSnapshot;
        base.notes = v;
        formBaseline = JSON.stringify(base);
      }
      editNotes = v;
      notesKnownForEdit = true;
    }
  }

  async function handleToggleRevealField(fieldId: string, secret: boolean) {
    if (!detail) return;
    if (secret && visibleSecrets[fieldId]) {
      visibleSecrets = { ...visibleSecrets, [fieldId]: false };
      // 隐藏即丢弃明文，下次显示重新向 agent 读取（高敏感会再次确认）
      const { [fieldId]: _dropped, ...rest } = revealedMap;
      revealedMap = rest;
      return;
    }
    if (revealedMap[fieldId] !== undefined) {
      visibleSecrets = { ...visibleSecrets, [fieldId]: true };
      return;
    }
    try {
      const res: Response = await bridge.request({
        type: "reveal",
        item_id: detail.id,
        field_ids: [fieldId],
        purpose: "display"
      });
      if (res.type === "revealed" && res.fields[0]) {
        revealedMap = { ...revealedMap, [fieldId]: res.fields[0].value };
        visibleSecrets = { ...visibleSecrets, [fieldId]: true };
        const logRes = await bridge.request({ type: "log", item_id: detail.id, limit: 5 });
        if (logRes.type === "log") itemLogs = logRes.entries;
      } else if (res.type === "denied") {
        onToast(res.message || "已拒绝高敏感读取");
      } else if (res.type === "error") {
        onToast(res.message);
      }
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  }

  async function handleCopyField(fieldId: string, label: string, secret: boolean) {
    if (!detail) return;
    try {
      if (secret || detail.sensitivity === "high") {
        const secs = await bridge.copySecret({
          source: "field",
          item_id: detail.id,
          field_id: fieldId
        });
        onToast(`已复制${label}（不写入系统剪贴板历史）`, secs);
      } else {
        let val = revealedMap[fieldId];
        if (val === undefined) {
          const rev = await bridge.request({
            type: "reveal",
            item_id: detail.id,
            field_ids: [fieldId],
            purpose: "copy"
          });
          if (rev.type === "revealed" && rev.fields[0]) {
            val = rev.fields[0].value;
            revealedMap = { ...revealedMap, [fieldId]: val };
          }
        }
        if (val !== undefined) {
          await bridge.copyPlain(val);
          onToast(`已复制${label}`);
        }
      }
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  }

  async function handleCopyTotp() {
    if (!detail?.has_totp) return;
    try {
      const secs = await bridge.copySecret({
        source: "totp",
        target: { item_id: detail.id }
      });
      onToast("已复制一次性验证码（不写入系统剪贴板历史）", secs);
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  }

  async function handleGenerateIntoField(idx: number) {
    const res = await bridge.request({ type: "generate_password", length: 24 });
    if (res.type === "password") {
      const row = editFields[idx];
      if (row) {
        row.value = res.value;
        row.dirtyValue = true;
        onToast("已填入 24 位随机高强度密码");
      }
    }
  }

  // 新建时切换模板：保留标题、备注、网址、标签、分组、AI 可读等通用输入；
  // 同名同类型的字段带上已填的值。会丢掉已填的字段值时先确认，取消则下拉框和草稿都不变。
  async function handleTemplateChange(select: HTMLSelectElement) {
    const prev = editTemplate;
    const next = select.value;
    if (next === prev) return;
    if (!isNew) {
      editTemplate = next;
      return;
    }
    const tpl = templates.find((t) => t.id === next);
    const newRows = (tpl?.fields ?? []).map((tf) => ({ label: tf.label, kind: tf.kind }));
    const filled = editFields.filter((f) => !f.removed && f.value);
    const lost = filled.filter((f) => !newRows.some((r) => r.label === f.label.trim() && r.kind === f.kind));
    if (lost.length > 0) {
      select.value = prev;
      const ok = await askConfirm({
        title: "切换模板会丢掉部分字段",
        message: `新模板没有这些字段，已填的值会丢掉：${lost.map((f) => f.label || "（未命名）").join("、")}。标题、备注、网址、标签和分组会保留。`,
        cancelLabel: "保留当前模板",
        confirmLabel: "切换并丢掉这些字段",
        danger: true
      });
      if (!ok) return;
      select.value = next;
    }
    const keep = new Map(filled.map((f) => [`${f.label.trim()}\u0000${f.kind}`, f.value]));
    editTemplate = next;
    editFields = newRows.map((r) => ({
      id: null,
      label: r.label,
      kind: r.kind,
      value: keep.get(`${r.label}\u0000${r.kind}`) ?? "",
      dirtyValue: true
    }));
    if (!sensitivityChosen) editSensitivity = defaultSensitivity(next, editGroupId);
  }

  function addCustomField() {
    editFields = [
      ...editFields,
      { id: null, label: "自定义字段", kind: "text", value: "", dirtyValue: true }
    ];
  }

  async function handleSave() {
    if (!editTitle.trim()) {
      onToast("请输入条目标题");
      return;
    }
    if (isNew && !groups.some((g) => g.id === editGroupId)) {
      onToast("请选择分组（原来选的分组已不存在）");
      return;
    }
    const urls = editUrlsText
      .split(/[\n,]/)
      .map((s) => s.trim())
      .filter(Boolean);
    const tags = editTagsText
      .split(/[,，]/)
      .map((s) => s.trim().replace(/^#/, ""))
      .filter(Boolean);

    if (saving) return;
    // 提交时的身份：回包回来时如果已经换成别的条目 / 别的新建草稿，就不能再改当前表单
    const origin = { itemId, draftKey };
    const stillSameDraft = () => itemId === origin.itemId && draftKey === origin.draftKey;
    saving = true;
    try {
      if (isNew) {
        const req: Request = {
          type: "create_item",
          group_id: editGroupId,
          item: {
            template: editTemplate,
            title: editTitle.trim(),
            urls,
            notes: editNotes,
            tags,
            sensitivity: sensitivityChosen ? editSensitivity : undefined,
            ai_readable: editAiReadable,
            fields: editFields
              .filter((f) => !f.removed && f.label.trim())
              .map((f) => ({
                label: f.label.trim(),
                kind: f.kind,
                value: f.value
              }))
          }
        };
        const res = await bridge.request(req);
        if (res.type === "item_saved") {
          if (stillSameDraft()) {
            onToast(`已新建条目「${editTitle.trim()}」 (v${res.version})`);
            // 立即结束这次新建：创建按钮消失，返回不再提示未保存
            editing = false;
            formBaseline = null;
            dirty = false;
          } else {
            onToast(`已新建条目 (v${res.version})`);
          }
          onSaved(res.item_id, origin);
        } else if (res.type === "error") {
          onToast(res.message);
        }
        return;
      }

      if (!detail) return;
      const changes: FieldChange[] = [];
      for (const row of editFields) {
        if (row.removed) {
          if (row.id) changes.push({ op: "remove", id: row.id });
          continue;
        }
        if (!row.id) {
          if (row.label.trim()) {
            changes.push({
              op: "add",
              label: row.label.trim(),
              kind: row.kind,
              value: row.value
            });
          }
          continue;
        }
        const orig = detail.fields.find((x) => x.id === row.id);
        const labelChanged = orig && orig.label !== row.label.trim();
        const kindChanged = orig && orig.kind !== row.kind;
        if (labelChanged || kindChanged || row.dirtyValue) {
          changes.push({
            op: "set",
            id: row.id,
            label: labelChanged ? row.label.trim() : undefined,
            kind: kindChanged ? row.kind : undefined,
            value: row.dirtyValue ? row.value : undefined
          });
        }
      }

      const res = await bridge.request({
        type: "update_item",
        item_id: detail.id,
        base_version: detail.version,
        move_to_group: editGroupId !== detail.group_id ? editGroupId : undefined,
        patch: {
          template: editTemplate !== detail.template ? editTemplate : undefined,
          title: editTitle.trim() !== detail.title ? editTitle.trim() : undefined,
          urls,
          tags,
          // 第 60 条：没拿到原文或没改过的备注不放进补丁，避免把隐藏的备注覆盖成空
          notes: notesKnownForEdit && editNotes !== notesOriginal ? editNotes : undefined,
          sensitivity: editSensitivity !== detail.sensitivity ? editSensitivity : undefined,
          ai_readable: editAiReadable !== detail.ai_readable ? editAiReadable : undefined,
          fields: changes.length > 0 ? changes : undefined,
          remove_attachments: removedAttachmentIds.length > 0 ? removedAttachmentIds : undefined
        }
      });

      if (res.type === "item_saved") {
        const savedId = res.item_id;
        const movedToNewId = savedId !== detail.id;
        moveIncompleteNotice = null;
        onToast(
          movedToNewId
            ? "已移动到目标分组（已建新条目，原条目已移入回收站）"
            : `已保存为历史版本 v${res.version}（旧版本完整保留）`
        );
        if (stillSameDraft()) {
          editing = false;
          formBaseline = null;
          dirty = false;
          onSaved(savedId, origin);
          await loadExistingItem(savedId);
        } else {
          onSaved(savedId, origin);
        }
      } else if (res.type === "error") {
        if (res.code === "move_incomplete") {
          moveIncompleteNotice = res.message;
          moveIncompleteTarget = editGroupId !== detail.group_id ? editGroupId : null;
          onToast(res.message);
          onSaved(detail.id, origin);
        } else {
          onToast(res.message);
        }
      } else if (res.type === "denied") {
        onToast(res.message);
      }
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    } finally {
      saving = false;
    }
  }

  /**
   * 处理未完成的跨组移动（agent 规则见接口说明 §8.3）：只发空补丁。
   * dest = 原分组 → 放弃移动、保留两份；dest = 目标分组 → 继续完成（原件变过时 agent 会要本机确认）。
   * 第一次移动时草稿的修改已写进新副本，所以处理完退出编辑、打开结果条目。
   */
  async function resolveIncompleteMove(dest: string) {
    if (!detail || resolvingMove) return;
    resolvingMove = true;
    try {
      const latest = await bridge.request({ type: "get_item", item_id: detail.id });
      if (latest.type !== "item") {
        onToast(latest.type === "error" ? latest.message : "读取原条目失败");
        return;
      }
      const res = await bridge.request({
        type: "update_item",
        item_id: detail.id,
        base_version: latest.version,
        move_to_group: dest,
        patch: {}
      });
      if (res.type === "item_saved") {
        const keptBoth = dest === latest.group_id;
        moveIncompleteNotice = null;
        moveIncompleteTarget = null;
        onToast(keptBoth ? "已放弃移动，两份都保留" : "已完成移动，原条目已移入回收站");
        // 第一次移动时草稿里的修改已经写进了新副本，这里退出编辑、打开结果条目，不会丢修改
        editing = false;
        formBaseline = null;
        dirty = false;
        onSaved(res.item_id, origin);
        await loadExistingItem(res.item_id);
      } else if (res.type === "error" || res.type === "denied") {
        onToast(res.message);
      }
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    } finally {
      resolvingMove = false;
    }
  }

  async function handleQuickPolicyUpdate(nextSens: Sensitivity, nextAi: boolean) {
    // 编辑中只改草稿，随“保存修改”一起提交（否则立即保存会让编辑草稿的 base_version 过期）
    if (saving) return;
    const sensDecision = canChangeSensitivityTo(
      currentAccess,
      activeSensitivity,
      nextSens,
      isNew ? currentGroup?.default_sensitivity : undefined
    );
    if (nextSens !== activeSensitivity && !sensDecision.allowed) {
      onToast(sensDecision.reason ?? "当前无权修改敏感度");
      return;
    }
    const aiDecision = canToggleAiReadableTo(currentAccess, activeAiReadable, nextAi);
    if (nextAi !== activeAiReadable && !aiDecision.allowed) {
      onToast(aiDecision.reason ?? "当前无权修改 AI 可读设置");
      return;
    }
    if (isNew || editing) {
      if (nextSens !== editSensitivity) sensitivityChosen = true;
      editSensitivity = nextSens;
      editAiReadable = nextAi;
      return;
    }
    if (!detail) return;
    const res = await bridge.request({
      type: "update_item",
      item_id: detail.id,
      base_version: detail.version,
      patch: {
        sensitivity: nextSens !== detail.sensitivity ? nextSens : undefined,
        ai_readable: nextAi !== detail.ai_readable ? nextAi : undefined
      }
    });
    if (res.type === "item_saved") {
      onToast(
        nextSens !== detail.sensitivity
          ? `敏感度已设为「${nextSens === "high" ? "高敏感" : "普通"}」`
          : `已${nextAi ? "开启" : "关闭"}「AI 可读」`
      );
      await loadExistingItem(detail.id);
      onSaved(detail.id, { itemId, draftKey });
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleRollback(ver: number) {
    if (editingBlocked) {
      onToast(UPDATE_EDIT_BLOCKED_MSG);
      return;
    }
    if (!currentAccess.canEditItems) {
      onToast(currentAccess.readOnlyReason ?? "当前分组禁止回滚");
      return;
    }
    if (!detail) return;
    const res = await bridge.request({
      type: "restore_item",
      item_id: detail.id,
      version: ver
    });
    if (res.type === "item_saved") {
      historyOpen = false;
      onToast(`已从 v${ver} 回滚并生成新版本 v${res.version}（历史记录不丢失）`);
      await loadExistingItem(detail.id);
      onSaved(detail.id, { itemId, draftKey });
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleTrash() {
    // 编辑中不能移入回收站（回收站只能恢复已保存的版本，未保存的修改会丢）
    if (!detail || editing) return;
    if (!currentAccess.canEditItems) {
      onToast(currentAccess.readOnlyReason ?? "当前分组禁止删除");
      return;
    }
    const res = await bridge.request({ type: "trash_item", item_id: detail.id });
    if (res.type === "item_saved") {
      onToast("已移入回收站（保留 30 天，期间可连同全部历史版本恢复）");
      onTrashed();
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleUploadAttachment() {
    if (editingBlocked) {
      onToast(UPDATE_EDIT_BLOCKED_MSG);
      return;
    }
    if (!currentAccess.canEditItems) {
      onToast(currentAccess.readOnlyReason ?? "当前分组禁止上传附件");
      return;
    }
    if (!detail) return;
    const picked = await bridge.pickOpenFile("选择要加密上传的附件（≤ 100 MB）", []);
    if (picked) {
      const res = await bridge.request({
        type: "add_attachment",
        item_id: detail.id,
        path: picked
      });
      if (res.type === "item_saved") {
        onToast("附件已单独加密保存");
        await loadExistingItem(detail.id);
      } else if (res.type === "error" || res.type === "denied") {
        onToast(res.message);
      }
    } else if (!bridge.isTauri) {
      // 只有浏览器预览模式（没有系统文件框）才给手填路径；桌面端取消选择就是取消
      showAttachInput = !showAttachInput;
    }
  }

  async function submitManualAttachment() {
    if (!detail || !manualAttachPath.trim()) return;
    const res = await bridge.request({
      type: "add_attachment",
      item_id: detail.id,
      path: manualAttachPath.trim()
    });
    if (res.type === "item_saved") {
      showAttachInput = false;
      onToast(`附件已加密关联 (v${res.version})`);
      await loadExistingItem(detail.id);
    } else if (res.type === "error") {
      onToast(res.message);
    }
  }

  async function handleDownloadAttachment(blobId: string, name: string) {
    if (!detail) return;
    // 用户在保存框里点了取消就什么都不做（以前会退回成相对路径，让 agent 把明文附件写进它自己的工作目录）
    const saveTo = await bridge.pickSaveFile("解密保存附件", name);
    if (!saveTo) return;
    const res = await bridge.request({
      type: "save_attachment",
      item_id: detail.id,
      blob_id: blobId,
      path: saveTo
    });
    if (res.type === "ok") {
      onToast(`附件已解密保存至 ${saveTo}`);
    } else if (res.type === "denied" || res.type === "error") {
      onToast(res.message);
    }
  }

  const activeSensitivity = $derived(editing ? editSensitivity : (detail?.sensitivity ?? "normal"));
  const activeAiReadable = $derived(editing ? editAiReadable : (detail?.ai_readable ?? false));
  const activeTemplate = $derived(editing ? editTemplate : (detail?.template ?? "login"));
  const normalSensDecision = $derived(
    canChangeSensitivityTo(
      currentAccess,
      activeSensitivity,
      "normal",
      isNew ? currentGroup?.default_sensitivity : undefined
    )
  );
  const highSensDecision = $derived(
    canChangeSensitivityTo(
      currentAccess,
      activeSensitivity,
      "high",
      isNew ? currentGroup?.default_sensitivity : undefined
    )
  );
  const aiToggleDecision = $derived(
    canToggleAiReadableTo(currentAccess, activeAiReadable, !activeAiReadable)
  );
  const primaryRef = $derived.by(() => {
    if (!detail) return "";
    const targetField =
      detail.fields.find((f) => f.kind === "password" || f.kind === "ssh_private_key") ??
      detail.fields[0];
    if (!targetField) return "";
    return buildPwReference(detail.group_name, detail.title, targetField.label, {
      groupId: detail.group_id,
      itemId: detail.id,
      fieldId: targetField.id
    });
  });
</script>

<div class="pw-detail-grid pw-no-print">
  <!-- 左主岛：字段详情、历史版本与编辑 -->
  <section class="pw-island" style="padding:10px 12px;display:flex;flex-direction:column;gap:12px">
    <div style="display:flex;align-items:flex-start;justify-content:space-between;gap:12px;padding-bottom:10px;border-bottom:1px solid var(--pw-line-subtle);flex-wrap:wrap">
      <div style="display:flex;align-items:center;gap:14px;min-width:0">
        <div class="pw-tpl-icon pw-tpl-icon--hero {activeSensitivity === 'high' ? 'pw-tpl-icon--amber' : ''}">
          <Icon template={activeTemplate} size={24} highSensitive={activeSensitivity === "high"} />
        </div>
        <div style="min-width:0">
          <div style="display:flex;align-items:center;gap:7px;flex-wrap:wrap">
            <button
              type="button"
              class="pw-btn pw-btn--ghost pw-btn--sm"
              style="padding:2px 8px"
              data-testid="detail-back-btn"
              onclick={onBack}
            >
              <Icon name="arrow_left" size={14} /> 返回列表
            </button>
            {#if detail && !isNew}
              <span class="pw-badge pw-badge--primary">
                {detail.group_name} · {templateDisplayName(detail.template, templates)}
              </span>
              <span class="pw-badge {activeSensitivity === 'high' ? 'pw-badge--amber' : 'pw-badge--neutral'}">
                {activeSensitivity === "high" ? "高敏感 · 每次确认" : "普通敏感度"}
              </span>
              <span class="pw-badge pw-badge--neutral pw-tabular" data-testid="detail-version-badge">
                版本 v{detail.version}
              </span>
              {#if currentGroup?.shared_from}
                <span class="pw-badge pw-badge--neutral" data-testid="detail-shared-from-badge">
                  共享自 {currentGroup.shared_from.owner_name} · {shareRoleLabel(currentGroup.shared_from.role)}
                </span>
              {/if}
              {#if currentAccess.isReadOnly}
                <span class="pw-badge pw-badge--amber" data-testid="detail-readonly-badge">
                  <Icon name="lock" size={11} tone="current" /> 只读
                </span>
              {/if}
              {#if currentAccess.isRotating}
                <span class="pw-badge pw-badge--amber" data-testid="detail-rotating-badge">
                  换钥匙冻结中
                </span>
              {/if}
            {:else}
              <span class="pw-badge pw-badge--primary">新建加密条目</span>
            {/if}
          </div>
          {#if !editing && detail}
            <h1
              data-testid="detail-title-heading"
              style="margin:4px 0 0;font-size:24px;overflow-wrap:anywhere"
            >
              {detail.title}
            </h1>
          {:else}
            <div class="pw-input-group" style="margin-top:6px;min-width:280px">
              <input
                type="text"
                data-testid="edit-title-input"
                class="pw-input"
                disabled={saving}
                bind:value={editTitle}
                placeholder="输入条目标题（如：GitHub 个人主账号）…"
              />
            </div>
          {/if}
        </div>
      </div>

      <div style="display:flex;gap:8px;flex-wrap:wrap">
        {#if !isNew && detail}
          <button
            type="button"
            class="pw-btn pw-btn--glass pw-btn--sm"
            data-testid="toggle-history-btn"
            onclick={() => (historyOpen = !historyOpen)}
          >
            历史版本 ({historyEntries.length || detail.version})
          </button>
        {/if}
        {#if editing}
          {#if !isNew}
            <button
              type="button"
              class="pw-btn pw-btn--glass pw-btn--sm"
              data-testid="discard-edit-btn"
              title="不保存，回到查看页面"
              onclick={() => (editing = false)}
            >
              放弃修改
            </button>
          {/if}
          <button
            type="button"
            class="pw-btn pw-btn--primary pw-btn--sm"
            data-testid="save-item-btn"
            disabled={saving}
            onclick={handleSave}
          >
            {saving ? "保存中…" : isNew ? "创建条目" : `保存修改 (生成 v${(detail?.version ?? 0) + 1})`}
          </button>
        {:else}
          <button
            type="button"
            class="pw-btn pw-btn--primary pw-btn--sm"
            data-testid="enter-edit-btn"
            disabled={itemEditDisabled}
            title={itemEditDisabledReason}
            onclick={enterEditMode}
          >
            编辑条目
          </button>
        {/if}
      </div>
    </div>

    {#if !isNew && !editing && currentAccess.readOnlyReason}
      <div class="pw-banner pw-banner--amber" data-testid="detail-readonly-banner">
        {currentAccess.readOnlyReason}
      </div>
    {/if}

    {#if moveIncompleteNotice}
      <div class="pw-banner pw-banner--amber" data-testid="move-incomplete-banner">
        <strong>跨组移动未完全完成：</strong>{moveIncompleteNotice}
        {#if detail}
          <div style="display:flex;gap:8px;margin-top:8px;flex-wrap:wrap">
            {#if moveIncompleteTarget}
              <button
                type="button"
                class="pw-btn pw-btn--primary pw-btn--sm"
                data-testid="move-incomplete-finish-btn"
                disabled={resolvingMove}
                onclick={() => moveIncompleteTarget && resolveIncompleteMove(moveIncompleteTarget)}
              >继续完成移动</button>
            {/if}
            <button
              type="button"
              class="pw-btn pw-btn--glass pw-btn--sm"
              data-testid="move-incomplete-abandon-btn"
              disabled={resolvingMove}
              onclick={() => detail && resolveIncompleteMove(detail.group_id)}
            >放弃移动，保留两份</button>
          </div>
        {/if}
      </div>
    {/if}

    <!-- 历史版本抽屉 -->
    {#if historyOpen && detail}
      <div
        data-testid="history-drawer"
        class="pw-card"
        style="padding:12px 14px;border-color:var(--pw-primary-border);display:flex;flex-direction:column;gap:10px"
      >
        <div style="display:flex;justify-content:space-between;align-items:center">
          <strong style="font-size:var(--pw-text-base)">全量历史版本记录（永久保留所有修改，可随时回滚）</strong>
          <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" onclick={() => (historyOpen = false)}>
            收起
          </button>
        </div>
        <div style="display:flex;flex-direction:column;gap:7px;font-size:var(--pw-text-sm)">
          {#each historyEntries as h (h.version)}
            <div class="pw-card" style="padding:8px 12px;display:flex;justify-content:space-between;align-items:center;gap:10px">
              <span class="pw-tabular">
                <strong>v{h.version}{h.version === detail.version ? "（当前版本）" : ""}</strong>
                · {formatTimeShort(h.updated_at)}
                · {h.device_name ?? "本机终端"}
                · {h.title}
              </span>
              {#if h.version === detail.version}
                <span class="pw-badge pw-badge--ai">当前生效</span>
              {:else}
                <button
                  type="button"
                  class="pw-btn pw-btn--glass pw-btn--sm"
                  data-testid="rollback-btn-v{h.version}"
                  disabled={itemEditDisabled}
                  title={itemEditDisabledReason}
                  onclick={() => handleRollback(h.version)}
                >
                  回滚到 v{h.version}
                </button>
              {/if}
            </div>
          {/each}
        </div>
      </div>
    {/if}

    {#if loading}
      <div style="padding:36px;text-align:center;color:var(--pw-ink-2)">正在从 pw agent 读取元数据…</div>
    {:else if isNew && !listsReady}
      <div style="padding:36px;text-align:center;color:var(--pw-ink-2)" data-testid="draft-waiting">正在读取分组和模板…</div>
    {:else if editing}
      <!-- 编辑 / 新建模式 -->
      <!-- 保存请求进行中禁用整个表单，避免回包后把提交之后的新输入冲掉 -->
      <fieldset disabled={saving} data-testid="edit-form" style="display:flex;flex-direction:column;gap:12px;border:0;margin:0;padding:0;min-width:0">
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
          <div>
            <label for="edit-group-sel" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);display:block;margin-bottom:4px">
              {isNew ? "所属分组" : "所属分组（可移动到其他分组）"}
            </label>
            <select
              id="edit-group-sel"
              class="pw-select"
              style="width:100%"
              bind:value={editGroupId}
              onchange={() => {
                // 没手动选过敏感度：跟着新分组的默认值走
                if (isNew && !sensitivityChosen) editSensitivity = defaultSensitivity(editTemplate, editGroupId);
              }}
            >
              {#each groups as g (g.id)}
                {@const gAcc = accessForGroup(g.id)}
                <option value={g.id} disabled={!gAcc.canEditItems && g.id !== detail?.group_id}>
                  {g.icon} {g.name}{!gAcc.canEditItems ? (gAcc.isRotating ? "（换钥匙中）" : "（只读）") : ""}
                </option>
              {/each}
            </select>
          </div>
          <div>
            <label for="edit-tpl-sel" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);display:block;margin-bottom:4px">
              条目模板
            </label>
            <select
              id="edit-tpl-sel"
              class="pw-select"
              style="width:100%"
              value={editTemplate}
              onchange={(e) => void handleTemplateChange(e.currentTarget)}
            >
              {#each templates as t (t.id)}
                <option value={t.id}>{t.name}</option>
              {/each}
            </select>
          </div>
        </div>

        {#if moveNotice}
          <div class="pw-banner pw-banner--amber" data-testid="shared-move-notice">
            {moveNotice}
          </div>
        {/if}

        <div style="display:flex;justify-content:space-between;align-items:center">
          <strong style="font-size:var(--pw-text-base)">字段列表（可自由增删改）</strong>
          <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" onclick={addCustomField}>
            + 新增字段
          </button>
        </div>

        {#each editFields as f, idx}
          {#if !f.removed}
            <div class="pw-card {isSecretFieldKind(f.kind) && editSensitivity === 'high' ? 'pw-card--high' : ''}" style="padding:12px;display:flex;flex-direction:column;gap:8px">
              <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">
                <div class="pw-input-group" style="flex:1;min-width:140px">
                  <input
                    type="text"
                    class="pw-input"
                    bind:value={f.label}
                    placeholder="字段显示名"
                    aria-label="字段显示名"
                  />
                </div>
                <select class="pw-select" bind:value={f.kind} aria-label="字段类型">
                  {#each KNOWN_FIELD_KINDS as k}
                    <option value={k}>{fieldKindLabel(k)}</option>
                  {/each}
                </select>
                {#if f.kind === "password"}
                  <button
                    type="button"
                    class="pw-btn pw-btn--glass pw-btn--sm"
                    onclick={() => handleGenerateIntoField(idx)}
                  >
                    随机生成
                  </button>
                {/if}
                <button
                  type="button"
                  class="pw-btn pw-btn--quiet-danger pw-btn--sm"
                  onclick={() => (f.removed = true)}
                >
                  删除
                </button>
              </div>

              {#if f.kind === "multiline" || f.kind === "ssh_private_key"}
                <textarea
                  class="pw-textarea pw-mono"
                  value={f.value}
                  oninput={(e) => {
                    f.value = (e.currentTarget as HTMLTextAreaElement).value;
                    f.dirtyValue = true;
                  }}
                  placeholder={f.id && !f.dirtyValue ? "未揭晓原值，留空并保持不改将保留原密文；输入新内容将覆盖" : "输入内容…"}
                ></textarea>
              {:else}
                <div class="pw-input-group">
                  <input
                    type={f.kind === "password" ? "text" : "text"}
                    class="pw-input {isSecretFieldKind(f.kind) ? 'pw-mono' : ''}"
                    data-testid="edit-field-val-{idx}"
                    value={f.value}
                    oninput={(e) => {
                      f.value = (e.currentTarget as HTMLInputElement).value;
                      f.dirtyValue = true;
                    }}
                    placeholder={f.id && !f.dirtyValue && isSecretFieldKind(f.kind)
                      ? "保持不改将保留原有机密值；输入新值则更新"
                      : "输入字段值…"}
                  />
                </div>
              {/if}
            </div>
          {/if}
        {/each}

        <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
          <div>
            <label for="edit-urls" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);display:block;margin-bottom:4px">
              匹配网址（每行或逗号分隔）
            </label>
            <textarea id="edit-urls" class="pw-textarea" style="min-height:60px" bind:value={editUrlsText} placeholder="https://example.com"></textarea>
          </div>
          <div>
            <label for="edit-tags" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);display:block;margin-bottom:4px">
              标签（逗号分隔）
            </label>
            <div class="pw-input-group">
              <input id="edit-tags" type="text" class="pw-input" bind:value={editTagsText} placeholder="开源, 2FA" />
            </div>
          </div>
        </div>

        <div>
          <label for="edit-notes" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);display:block;margin-bottom:4px">
            加密备注
          </label>
          {#if isNew || notesKnownForEdit}
            <textarea id="edit-notes" data-testid="edit-notes-input" class="pw-textarea" bind:value={editNotes} placeholder="补充说明（同样随条目端到端加密）…"></textarea>
          {:else}
            <div class="pw-card" style="padding:10px 12px;display:flex;justify-content:space-between;align-items:center;gap:10px">
              <span style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">高敏感条目的备注已隐藏；不读取就保存不会改动原备注。</span>
              <button type="button" id="edit-notes" class="pw-btn pw-btn--glass pw-btn--sm" data-testid="edit-notes-unlock-btn" onclick={handleUnlockNotesForEdit}>
                读取备注后编辑
              </button>
            </div>
          {/if}
        </div>

        {#if detail && detail.attachments.length > 0}
          <div class="pw-card" style="padding:12px">
            <div style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);margin-bottom:6px">已有加密附件</div>
            {#each detail.attachments as att (att.blob_id)}
              {#if !removedAttachmentIds.includes(att.blob_id)}
                <div style="display:flex;justify-content:space-between;align-items:center;padding:4px 0">
                  <span class="pw-mono" style="font-size:var(--pw-text-sm)">{att.name} ({formatBytes(att.size)})</span>
                  <button
                    type="button"
                    class="pw-btn pw-btn--quiet-danger pw-btn--sm"
                    onclick={() => (removedAttachmentIds = [...removedAttachmentIds, att.blob_id])}
                  >
                    移除附件
                  </button>
                </div>
              {/if}
            {/each}
          </div>
        {/if}
      </fieldset>
    {:else if detail}
      <!-- 查看详情模式（与 final/detail.html 一致） -->
      <div style="display:flex;flex-direction:column;gap:10px">
        {#each detail.fields as field (field.id)}
          {#if field.kind === "totp" && !detail.has_totp}
            <!-- 第 66 条：模板自带的空验证码字段不算配置了验证码，不给复制和读取按钮 -->
            <div class="pw-card pw-field-row" data-testid="totp-not-configured">
              <div style="min-width:0;flex:1">
                <div style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);margin-bottom:3px">{field.label}</div>
                <span style="color:var(--pw-ink-3)">未配置验证码（编辑条目填入验证码种子后可用）</span>
              </div>
            </div>
          {:else if field.kind === "totp" && field.id !== firstTotpFieldId}
            <!-- 多个验证码字段时只在第一处显示一次当前验证码（agent 取第一个非空的字段） -->
          {:else if field.kind === "totp"}
            <div class="pw-card pw-field-row" data-testid="totp-card">
              <div style="min-width:0;flex:1">
                <div style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);margin-bottom:3px">
                  {totpFieldCount > 1 ? "一次性验证码" : field.label} (TOTP · 每 30 秒自动轮换)
                </div>
                {#if totpData}
                  <TotpRing
                    code={totpData.code}
                    remainingSecs={totpData.remaining_secs}
                    period={totpData.period}
                  />
                {:else if detail.sensitivity === "high"}
                  <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" data-testid="totp-fetch-btn" onclick={() => detail && refreshTotp(detail.id)}>
                    获取验证码（需本机确认）
                  </button>
                {:else}
                  <span class="pw-mono" style="color:var(--pw-ink-3)">未配置有效 TOTP 种子</span>
                {/if}
              </div>
              <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" data-testid="totp-copy-btn" onclick={handleCopyTotp}>
                复制验证码
              </button>
            </div>
          {:else if isSecretFieldKind(field.kind)}
            <div class="pw-card {detail.sensitivity === 'high' ? 'pw-card--high' : ''} pw-field-row">
              <div style="min-width:0;flex:1">
                <div
                  style="font-size:var(--pw-text-sm);font-weight:600;color:{detail.sensitivity === 'high' ? 'var(--pw-amber-text)' : 'var(--pw-ink-3)'};margin-bottom:2px"
                >
                  {field.label}{detail.sensitivity === "high" ? "（高敏感 · 复制 30 秒后自动清空剪贴板）" : "（复制 30 秒后自动清空剪贴板）"}
                </div>
                <div
                  data-testid="secret-field-display-{field.id}"
                  class="pw-mono {visibleSecrets[field.id] ? 'pw-revealed-text' : ''}"
                  style="font-size:var(--pw-text-base);word-break:break-all;white-space:pre-wrap"
                >
                  {visibleSecrets[field.id] && revealedMap[field.id] !== undefined
                    ? revealedMap[field.id]
                    : "••••••••••••••••••••••••••••"}
                </div>
              </div>
              <div style="display:flex;gap:6px;flex-shrink:0">
                <button
                  type="button"
                  class="pw-btn pw-btn--glass pw-btn--sm"
                  data-testid="reveal-btn-{field.id}"
                  onclick={() => handleToggleRevealField(field.id, true)}
                >
                  {visibleSecrets[field.id] ? "隐藏" : "显示"}
                </button>
                <button
                  type="button"
                  class="pw-btn pw-btn--primary pw-btn--sm"
                  onclick={() => handleCopyField(field.id, field.label, true)}
                >
                  复制{field.label}
                </button>
              </div>
            </div>
          {:else}
            <div class="pw-card pw-field-row">
              <div style="min-width:0;flex:1">
                <div style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);margin-bottom:2px">
                  {field.label}
                </div>
                <div style="font-size:var(--pw-text-md);word-break:break-all;white-space:pre-wrap">
                  {#if revealedMap[field.id] !== undefined}
                    {revealedMap[field.id]}
                  {:else}
                    <span style="color:var(--pw-ink-3)">高敏感保护中（点击右侧读取）</span>
                  {/if}
                </div>
              </div>
              <div style="display:flex;gap:6px;flex-shrink:0">
                {#if revealedMap[field.id] === undefined}
                  <button
                    type="button"
                    class="pw-btn pw-btn--glass pw-btn--sm"
                    onclick={() => handleToggleRevealField(field.id, false)}
                  >
                    读取
                  </button>
                {/if}
                <button
                  type="button"
                  class="pw-btn pw-btn--glass pw-btn--sm"
                  onclick={() => handleCopyField(field.id, field.label, false)}
                >
                  复制
                </button>
              </div>
            </div>
          {/if}
        {/each}

        {#if detail.urls.length > 0}
          <div class="pw-card pw-field-row">
            <div style="min-width:0;flex:1">
              <div style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);margin-bottom:2px">
                匹配网址（优先完全相同主机名，跨域 iframe 不自动填充）
              </div>
              <div style="font-size:var(--pw-text-md);word-break:break-all">
                {detail.urls.join(" · ")}
              </div>
            </div>
            <button
              type="button"
              class="pw-btn pw-btn--glass pw-btn--sm"
              onclick={async () => {
                await bridge.copyPlain(detail!.urls[0]!);
                onToast("已复制网址");
              }}
            >
              复制网址
            </button>
          </div>
        {/if}

        {#if primaryRef}
          <div class="pw-card pw-field-row">
            <div style="min-width:0;flex:1">
              <div style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);margin-bottom:2px">
                命令行与 .pw.toml 环境变量引用
              </div>
              <div class="pw-mono" style="font-size:var(--pw-text-base);word-break:break-all">{primaryRef}</div>
            </div>
            <button
              type="button"
              class="pw-btn pw-btn--glass pw-btn--sm"
              onclick={async () => {
                await bridge.copyPlain(primaryRef);
                onToast("已复制 pw:// 引用");
              }}
            >
              复制引用
            </button>
          </div>
        {/if}

        <!-- 附件与备注 -->
        <div class="pw-card" style="padding:9px 12px;display:flex;flex-direction:column;gap:8px">
          <div style="display:flex;justify-content:space-between;align-items:center">
            <div style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3)">
              加密附件（≤ 100 MB · 独立 AttachmentKey 加密）与备注
            </div>
            <button
              type="button"
              class="pw-btn pw-btn--glass pw-btn--sm"
              disabled={itemEditDisabled}
              title={itemEditDisabledReason}
              onclick={handleUploadAttachment}
            >
              + 上传附件
            </button>
          </div>

          {#if showAttachInput}
            <div style="display:flex;gap:8px">
              <div class="pw-input-group" style="flex:1">
                <input type="text" class="pw-input pw-mono" bind:value={manualAttachPath} placeholder="输入本机附件文件路径…" />
              </div>
              <button type="button" class="pw-btn pw-btn--primary pw-btn--sm" onclick={submitManualAttachment}>
                加密上传
              </button>
            </div>
          {/if}

          {#if detail.attachments.length > 0}
            <div style="display:flex;flex-direction:column;gap:6px">
              {#each detail.attachments as att (att.blob_id)}
                <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;padding:6px 10px;border-radius:10px;background:var(--pw-glass-input-bg);border:1px solid var(--pw-line-subtle)">
                  <span style="font-size:var(--pw-text-sm)">
                    附件：<code class="pw-mono">{att.name}</code>（{formatBytes(att.size)} · 独立密钥加密）
                  </span>
                  <button
                    type="button"
                    class="pw-btn pw-btn--glass pw-btn--sm"
                    onclick={() => handleDownloadAttachment(att.blob_id, att.name)}
                  >
                    下载保存
                  </button>
                </div>
              {/each}
            </div>
          {/if}

          {#if detail.sensitivity === "high" || detail.notes}
            <div class="pw-field-row" style="padding:0;align-items:flex-start">
              <div style="min-width:0;flex:1">
                <div style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);margin-bottom:2px">备注（按机密处理，默认隐藏）</div>
                <div
                  data-testid="notes-display"
                  class={notesVisible ? "pw-revealed-text" : ""}
                  style="font-size:var(--pw-text-base);color:var(--pw-ink-2);white-space:pre-wrap;word-break:break-all"
                >
                  {notesVisible && notesPlain !== null ? notesPlain || "（无备注）" : "••••••••••••"}
                </div>
              </div>
              <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" data-testid="notes-reveal-btn" onclick={handleToggleNotes}>
                {notesVisible ? "隐藏备注" : "显示备注"}
              </button>
            </div>
          {/if}

          {#if detail.tags.length > 0}
            <div style="display:flex;gap:6px;flex-wrap:wrap">
              {#each detail.tags as tag}
                <span class="pw-badge pw-badge--neutral pw-badge--clip" style="max-width:100%" title={tag}>#{tag}</span>
              {/each}
            </div>
          {/if}
        </div>
      </div>
    {/if}
  </section>

  <!-- 右侧：权限边界与本机访问审计岛 -->
  <aside style="display:flex;flex-direction:column;gap:12px">
    <section class="pw-island" style="padding:12px 14px;display:flex;flex-direction:column;gap:14px" aria-label="敏感度与 AI 权限设置">
      <div>
        <h2 style="margin:0;font-size:var(--pw-text-lg)">读取权限与 AI 隔离</h2>
        <p style="margin:4px 0 0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
          以下策略仅允许人工在桌面端或交互终端修改，MCP 渠道无权变更或删除条目。
        </p>
        {#if !currentAccess.canEditItems && currentAccess.readOnlyReason}
          <p data-testid="policy-readonly-hint" style="margin:6px 0 0;font-size:var(--pw-text-xs);color:var(--pw-amber-text)">
            {currentAccess.readOnlyReason}
          </p>
        {/if}
      </div>

      <div>
        <div data-testid="sensitivity-group-default-label" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3);margin-bottom:6px">
          {#if currentGroup}
            敏感度级别（「{currentGroup.name}」分组默认{currentGroup.default_sensitivity === "high" ? "高敏感" : "普通"}）
          {:else}
            敏感度级别
          {/if}
        </div>
        <div class="pw-segmented" style="width:100%" role="group" aria-label="敏感度级别">
          <button
            type="button"
            class="pw-segmented-btn {activeSensitivity === 'normal' ? 'is-active' : ''}"
            data-testid="sensitivity-normal-btn"
            aria-pressed={activeSensitivity === "normal"}
            disabled={!normalSensDecision.allowed}
            title={normalSensDecision.reason}
            onclick={() => handleQuickPolicyUpdate("normal", activeAiReadable)}
          >
            普通
          </button>
          <button
            type="button"
            class="pw-segmented-btn {activeSensitivity === 'high' ? 'is-active-amber' : ''}"
            data-testid="sensitivity-high-btn"
            aria-pressed={activeSensitivity === "high"}
            disabled={!highSensDecision.allowed}
            title={highSensDecision.reason}
            onclick={() => handleQuickPolicyUpdate("high", activeAiReadable)}
          >
            高敏感
          </button>
        </div>
        {#if currentAccess.canEditItems && !normalSensDecision.allowed && normalSensDecision.reason}
          <p data-testid="sensitivity-member-hint" style="margin:5px 0 0;font-size:var(--pw-text-xs);color:var(--pw-amber-text)">
            {normalSensDecision.reason}
          </p>
        {/if}
        <p style="margin:7px 0 0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
          {activeSensitivity === "high"
            ? `每次显示、复制、pw run 注入、浏览器填充或 SSH 签名均需 ${confirmMethodLabel()} 人工确认。`
            : "解锁期间直接读取不弹框；适合日常高频且非核心资产。"}
        </p>
      </div>

      <div class="pw-card" style="padding:12px 14px;display:flex;align-items:center;justify-content:space-between;gap:12px">
        <div>
          <strong style="font-size:var(--pw-text-base);display:block">允许 AI 读取明文 (MCP)</strong>
          <span style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
            {activeAiReadable
              ? "已开启：允许 pw mcp 的 get / totp 工具读取明文（高敏感仍需人工确认）"
              : "已关闭：MCP 仅能检索标题、字段名与 pw:// 引用，拒绝返回任何明文值"}
          </span>
          {#if currentAccess.canEditItems && !aiToggleDecision.allowed && aiToggleDecision.reason}
            <div data-testid="ai-member-hint" style="margin-top:4px;font-size:var(--pw-text-xs);color:var(--pw-amber-text)">
              {aiToggleDecision.reason}
            </div>
          {/if}
        </div>
        <label class="pw-switch pw-switch--ai" aria-label="AI 可读开关" title={aiToggleDecision.reason}>
          <input
            type="checkbox"
            data-testid="ai-readable-toggle"
            checked={activeAiReadable}
            disabled={!aiToggleDecision.allowed}
            onchange={async (e) => {
              const box = e.currentTarget as HTMLInputElement;
              await handleQuickPolicyUpdate(activeSensitivity, box.checked);
              // 被拒绝或失败时让开关回到真实状态
              box.checked = activeAiReadable;
            }}
          />
          <span class="pw-switch-track"></span>
        </label>
      </div>

      {#if !isNew && detail}
        <div style="display:flex;justify-content:flex-end">
          <button
            type="button"
            class="pw-btn pw-btn--danger-outline pw-btn--sm"
            data-testid="trash-item-btn"
            disabled={editing || itemEditDisabled}
            title={editing ? "编辑中不能移入回收站：请先保存或放弃修改" : (itemEditDisabledReason ?? "移入回收站（30 天内可恢复）")}
            onclick={handleTrash}
          >
            移入回收站
          </button>
        </div>
      {/if}
    </section>

    <section class="pw-island" style="padding:12px 14px;display:flex;flex-direction:column;gap:9px" aria-label="本机访问日志摘要">
      <div style="display:flex;justify-content:space-between;align-items:center">
        <h2 style="margin:0;font-size:var(--pw-text-md)">最近本机访问 (pw log)</h2>
        <span class="pw-badge pw-badge--neutral">仅存本机</span>
      </div>
      {#if itemLogs.length === 0}
        <div class="pw-card" style="padding:12px;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
          暂无该条目的访问记录。
        </div>
      {:else}
        {#each itemLogs as entry}
          <div class="pw-card" style="padding:9px 11px;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
            <strong
              class="pw-tabular"
              style="color:{entry.outcome === 'denied' || entry.outcome === 'failed' ? 'var(--pw-danger-text)' : 'var(--pw-ink-1)'}"
            >
              {formatTimeShort(entry.time)} ·
              {entry.outcome === "confirmed"
                ? "已确认"
                : entry.outcome === "allowed"
                  ? "放行"
                  : entry.outcome === "denied"
                    ? "拒绝"
                    : "失败"}
            </strong>
            <br />
            渠道：<code class="pw-mono">{entry.channel}{entry.exe_path ? ` (${entry.exe_path})` : ""}</code>
            {entry.detail ? ` · ${entry.detail}` : ""}
          </div>
        {/each}
      {/if}
    </section>
  </aside>
</div>
