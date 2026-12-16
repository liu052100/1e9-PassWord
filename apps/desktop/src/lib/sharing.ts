import type {
  GroupSummary,
  LocalErrorCode,
  MemberStatus,
  Sensitivity,
  SharedGroupStatus,
  ShareGroup,
  ShareJoinState,
  ShareRole
} from "@1e9pw/ui-shared";
import { translateErrorMessage } from "@1e9pw/ui-shared";

export interface GroupAccess {
  isIncoming: boolean;
  isOwnedShared: boolean;
  isReadOnly: boolean;
  isRotating: boolean;
  canEditItems: boolean;
  canManageGroup: boolean;
  canRelaxSecurity: boolean;
  isSharedBoundary: boolean;
  localOnly: boolean;
  syncError: LocalErrorCode | null;
  readOnlyReason: string | null;
}

/** 需求 §10：有 active 成员、未结束邀请或未完成换钥匙任务，任一项成立就算共享组。 */
export function isGroupSharedOwned(share: ShareGroup | undefined): boolean {
  if (!share) return false;
  return (
    share.rotation_id !== null ||
    share.invites.length > 0 ||
    share.pending.length > 0 ||
    (share.awaiting_invites?.length ?? 0) > 0 ||
    share.members.some((m) => m.status === "active")
  );
}

export function groupAccess(
  group: GroupSummary | undefined,
  ownedShare: ShareGroup | undefined,
  sharedStatus: SharedGroupStatus | undefined
): GroupAccess {
  const isIncoming = Boolean(group?.shared_from);
  const isOwnedShared = !isIncoming && isGroupSharedOwned(ownedShare);
  const isReadOnly = group?.shared_from?.role === "read";
  const isRotating = Boolean(
    group?.shared_from?.rotating || sharedStatus?.rotating || ownedShare?.rotation_id
  );
  const canEditItems = !isReadOnly && !isRotating;
  const readOnlyReason = isRotating
    ? "该分组正在换钥匙，暂时冻结写入"
    : isReadOnly
      ? "当前为只读共享分组，无法修改、删除或移动条目"
      : null;

  return {
    isIncoming,
    isOwnedShared,
    isReadOnly,
    isRotating,
    canEditItems,
    canManageGroup: !isIncoming,
    canRelaxSecurity: !isIncoming,
    isSharedBoundary: isIncoming || isOwnedShared,
    localOnly: Boolean(sharedStatus?.local_only),
    syncError: sharedStatus?.error ?? null,
    readOnlyReason
  };
}

export interface PolicyDecision {
  allowed: boolean;
  reason?: string;
}

export function canChangeSensitivityTo(
  access: GroupAccess,
  current: Sensitivity,
  next: Sensitivity,
  groupDefault?: Sensitivity
): PolicyDecision {
  if (!access.canEditItems) {
    return { allowed: false, reason: access.readOnlyReason ?? "当前分组禁止修改" };
  }
  if (!access.canRelaxSecurity && next === "normal" && (current === "high" || groupDefault === "high")) {
    return { allowed: false, reason: "只有分组主人能将敏感度降为普通" };
  }
  return { allowed: true };
}

export function canToggleAiReadableTo(
  access: GroupAccess,
  current: boolean,
  next: boolean
): PolicyDecision {
  if (!access.canEditItems) {
    return { allowed: false, reason: access.readOnlyReason ?? "当前分组禁止修改" };
  }
  if (!access.canRelaxSecurity && !current && next) {
    return { allowed: false, reason: "只有分组主人能开启 AI 可读" };
  }
  return { allowed: true };
}

export function describeMoveNotice(
  fromGroup: GroupSummary | undefined,
  toGroup: GroupSummary | undefined,
  ownedShares: Record<string, ShareGroup>
): string | null {
  if (!fromGroup || !toGroup || fromGroup.id === toGroup.id) return null;
  const fromShared = Boolean(fromGroup.shared_from) || isGroupSharedOwned(ownedShares[fromGroup.id]);
  const toShared = Boolean(toGroup.shared_from) || isGroupSharedOwned(ownedShares[toGroup.id]);
  if (!fromShared && !toShared) return null;
  return "涉及共享分组移动：会在目标分组建新条目，原条目进回收站（历史版本留在原分组）。";
}

export function sanitizeVerificationCode(raw: string): string {
  return raw.replace(/[^0-9]/g, "").slice(0, 6);
}

export function isValidVerificationCode(code: string): boolean {
  return /^[0-9]{6}$/.test(code);
}

export function formatVerificationCode(code: string): string {
  const clean = sanitizeVerificationCode(code);
  return clean.length === 6 ? `${clean.slice(0, 3)} ${clean.slice(3)}` : clean;
}

export function shareRoleLabel(role: ShareRole): string {
  return role === "edit" ? "可编辑" : "只读";
}

export function memberStatusLabel(status: MemberStatus): string {
  switch (status) {
    case "active":
      return "正常";
    case "left":
      return "已退出";
    case "removed":
      return "已移除";
    default:
      return status;
  }
}

export interface JoinStatusMeta {
  label: string;
  tone: "neutral" | "primary" | "amber" | "ai" | "danger";
  hint: string;
  canCancel: boolean;
  canPoll: boolean;
  isApproved: boolean;
}

export function joinStatusMeta(state: ShareJoinState): JoinStatusMeta {
  switch (state.status) {
    case "preview":
      return {
        label: "待确认",
        tone: "neutral",
        hint: "核对主人、分组与权限后点击「接受邀请」提交申请。",
        canCancel: false,
        canPoll: false,
        isApproved: false
      };
    case "submitting":
      return {
        label: "提交中",
        tone: "neutral",
        hint: "申请已保存在本机，正在等待服务器确认收下…",
        canCancel: true,
        canPoll: true,
        isApproved: false
      };
    case "waiting_owner":
      return {
        label: "等待主人上线",
        tone: "amber",
        hint: "等待主人上线并公布随机数，核验通过后将显示 6 位核对码。",
        canCancel: true,
        canPoll: true,
        isApproved: false
      };
    case "pending":
      return {
        label: "待主人批准",
        tone: "primary",
        hint: "请通过微信、飞书等可信渠道把下方 6 位核对码告诉主人，由主人手动输入核对。",
        canCancel: true,
        canPoll: true,
        isApproved: false
      };
    case "approved":
      return {
        label: "已批准",
        tone: "ai",
        hint: "已验签并加入该共享分组，侧栏会自动出现对应分组。",
        canCancel: false,
        canPoll: false,
        isApproved: true
      };
    case "rejected":
      return {
        label: "已被拒绝",
        tone: "danger",
        hint: "主人已拒绝此次申请。",
        canCancel: false,
        canPoll: false,
        isApproved: false
      };
    case "expired":
      return {
        label: "已过期",
        tone: "amber",
        hint: "邀请已过期，请让主人重新发送邀请链接。",
        canCancel: false,
        canPoll: false,
        isApproved: false
      };
    case "failed":
      return {
        label: "邀请已被占用",
        tone: "danger",
        hint: "该邀请已被占用，请让主人拒绝待批准申请并重发邀请。",
        canCancel: false,
        canPoll: false,
        isApproved: false
      };
    case "cancelled":
      return {
        label: "已取消",
        tone: "neutral",
        hint: "你已取消此次加入申请。",
        canCancel: false,
        canPoll: false,
        isApproved: false
      };
    default:
      // 接口说明 §8.2：未知状态绝不能当作已批准
      return {
        label: "未知状态",
        tone: "neutral",
        hint: "收到暂不支持的申请状态，请刷新或升级客户端后再查看。",
        canCancel: false,
        canPoll: true,
        isApproved: false
      };
  }
}

export const LOCAL_ONLY_UPGRADE_HINT =
  "你自己的服务器不支持共享，连接只存本机；升级你的服务器后才能在你的其他设备上看到共享分组。";

/**
 * 成员端共享连接的同步错误文案。服务器拒绝共享令牌多半是被移出：agent 连续确认 3 次后自动退出并清除本机缓存，
 * 所以不沿用设备令牌作废的“重新配对”提示。
 */
export function memberSyncErrorText(code: LocalErrorCode): string {
  if (code === "token_revoked") {
    return "主人的服务器拒绝了访问，你可能已被移出这个共享分组，拿不到新的修改。再确认几次无误后，本机会自动清除这个分组的缓存。";
  }
  return translateErrorMessage(code, "");
}
