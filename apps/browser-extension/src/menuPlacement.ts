// 账号列表放在哪。浏览器自带的密码提示固定弹在输入框正下方，盖在所有网页内容上面，插件也查不到它有没有弹，
// 所以列表尽量不放下面：先右侧、再左侧、再上方，都放不下才放下面。

export interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

const GAP = 4;
/** 图标常占着输入框两头，真正的边框在输入框外面，放旁边时多留一点。 */
const SIDE_GAP = 16;
const EDGE = 8;
const MIN_WIDTH = 260;
const MAX_WIDTH = 360;

const clamp = (n: number, min: number, max: number) => Math.max(min, Math.min(n, max));

/** wanted：列表完整显示需要的高度；放不下时返回的高度会小一些，由列表自己滚动。 */
export function placeMenu(field: Box, wanted: number, view: { width: number; height: number }): Box {
  const right = field.left + field.width;
  const bottom = field.top + field.height;
  const ideal = clamp(field.width, MIN_WIDTH, MAX_WIDTH);

  // 旁边：底边和输入框对齐、向上展开。浏览器的提示可能比输入框宽，向下展开还是会碰上
  const roomRight = view.width - EDGE - right - SIDE_GAP;
  const roomLeft = field.left - SIDE_GAP - EDGE;
  if (Math.max(roomRight, roomLeft) >= MIN_WIDTH) {
    const onRight = roomRight >= MIN_WIDTH;
    const width = Math.min(ideal, onRight ? roomRight : roomLeft);
    const height = Math.min(wanted, Math.max(0, view.height - EDGE * 2));
    return {
      left: onRight ? right + SIDE_GAP : field.left - SIDE_GAP - width,
      top: clamp(bottom - height, EDGE, Math.max(EDGE, view.height - EDGE - height)),
      width,
      height
    };
  }

  const width = Math.min(ideal, view.width - EDGE * 2);
  const left = Math.max(EDGE, Math.min(field.left, view.width - EDGE - width));
  const above = field.top - GAP - EDGE;
  const below = view.height - bottom - GAP - EDGE;
  const over = above >= wanted || above > below;
  const height = Math.min(wanted, Math.max(0, over ? above : below));
  return { left, top: over ? field.top - GAP - height : bottom + GAP, width, height };
}
