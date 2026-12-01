// 选中态的两种写法 (czl-skill frontend-design: 整行与导航当前项用品牌浅底)。
// hover 仍是中性的 bg-secondary; 选中项悬停时保持浅底, 不被 hover 盖成灰色。

/** 列表选中行: 文字跟着变品牌深色, 行内图标 (星标、附件等) 保留各自颜色。 */
export const SELECTED_ROW = "bg-brand-soft text-brand-strong hover:bg-brand-soft";

/** 侧栏 / 导航当前项: 文字与图标都用品牌深色。 */
export const SELECTED_NAV = "bg-brand-soft text-brand-strong hover:bg-brand-soft hover:text-brand-strong [&_svg]:text-brand-strong";
