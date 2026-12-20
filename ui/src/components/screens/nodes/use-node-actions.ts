import { configWriteFeedback } from '@/store/config-write-feedback';
import { useCallback } from 'react';
import type { TFunction } from 'i18next';
import type { ServerConfig } from '@/contracts/types';
import type { DialogDesc } from '@/components/dialogs/dialog-store';
import { api } from '@/ipc';
import { toast } from '@/lib/error-handler';
import { editRoute } from '@/lib/staged-config';
import type { SubmitStagedEdit } from '@/lib/staged-config';
import { canCloneServer, meshSingletonConflict } from '@/domain/endpoint-routes';
import { editDialogFor } from './node-edit-routing';

interface Args {
  servers: ServerConfig[];
  t: TFunction;
  stagingEnabled: boolean;
  submitEdit: SubmitStagedEdit;
  openDialog: (dialog: DialogDesc) => void;
  selectedIds: ReadonlySet<string>;
  setSelectedIds: React.Dispatch<React.SetStateAction<Set<string>>>;
  visibleServers: readonly ServerConfig[];
}

/** 节点卡/批选条的单节点与批量动作：复制链接、克隆、编辑、勾选、全选、批量复制链接。 */
export function useNodeActions({
  servers,
  t,
  stagingEnabled,
  submitEdit,
  openDialog,
  selectedIds,
  setSelectedIds,
  visibleServers,
}: Args) {
  // 后端对 WireGuard/Tailscale/SSH/Custom 明确返错（无标准分享链接形态，见 commands/server.rs），
  // 原先只 console.error → 用户点了毫无反应，与「按钮失灵」无法区分。
  const copyLink = useCallback(
    async (server: ServerConfig) => {
      let url: string;
      try {
        url = await api.server.generateUrl(server);
      } catch (err) {
        console.error('[NodesScreen] generate share url failed:', err);
        toast.error(t('nodes.copyLinkUnsupported'));
        return;
      }
      // 剪贴板失败与「协议无分享链接」是两回事：原先同一个 catch 兜住两者，把「链接生成好了但没写进剪贴板」
      // 谎报成「该协议不支持分享」——用户据此以为协议不支持，实际重试即可。批量版 copyLinksBatch 本就分段，此处对齐。
      try {
        await navigator.clipboard.writeText(url);
        toast.success(t('nodes.copyLinkOk'));
      } catch (err) {
        console.error('[NodesScreen] copy link to clipboard failed:', err);
        toast.error(t('nodes.copyLinksFailed'));
      }
    },
    [t]
  );

  /** 克隆：剥离 id（新建）+ subscriptionId/providerName（克隆体归自建，不随订阅刷新被当差集删除）。 */
  const cloneServer = useCallback(
    async (server: ServerConfig) => {
      // 「WARP 单例硬闸门拦第二个（手输/导入/克隆全经 saveServer）」：克隆是绕开表单直调 server:add
      // 的一条造节点路径，后端 server_add 无守卫 → 不在此拦就能造出第二个 WARP（抢内核 utun 致
      // `Connect: resource busy` FATAL，真机实证）。判定走 `meshSingletonConflict`（与三个弹窗同一
      // 真值）；文案留克隆专属（「无法克隆出第二个」比通用的「请先注销现有 WARP」更贴当前动作）。
      // 不传 editingId：克隆语义恒为「再加一个」，源节点自身即占槽 → 必然被拦。
      //
      // **Tailscale 那一支已撤**（2026-09-11）：单例槽只剩 WARP，克隆 TS 节点不再被拦，随之删掉的
      // `nodes.cloneTsSingleton` 说的是被实测推翻的「多个 TS 互相顶掉 tailnet 地址」。真实相交由
      // 生成侧 `endpoint_force_route_report` 检出（创建期判不了：新节点还没连上控制面）。
      const slot = meshSingletonConflict(server, servers);
      if (!canCloneServer(server) || slot) {
        toast.error(t('nodes.cloneWarpSingleton'));
        return;
      }
      const { id, subscriptionId, providerName, ...rest } = server;
      const cloneName = t('nodes.cloneName', { name: server.name });
      try {
        // 配置暂存闸门（与 NodeDialog 同形）。克隆 = 造一个新 `servers` 元素，无任何副作用 ⇒ 默认腿。
        // 删除不再按节点类型分流：TS state / WARP 注销也由 Apply 的持久删除事务延迟执行。
        if (editRoute('servers', stagingEnabled) === 'staged') {
          const entityId = crypto.randomUUID();
          void submitEdit({
            id: `server:${entityId}`,
            kind: 'server',
            label: t('home.stagedNodeClone', { name: cloneName }),
            entityPath: ['servers', entityId],
            nextValue: { ...rest, id: entityId, name: cloneName },
          });
          return;
        }
        const canAnnounce = configWriteFeedback();
        await api.server.add({ ...rest, name: cloneName });
        // 原型 :4514 克隆成功即 notify('已克隆节点','ok')。副本落在**自建**分组（上方剥了 subscriptionId），
        // 当前若停在订阅 tab，新卡不在本 tab 可见 → 无 toast 时点了完全没反应，比原型更需要这条反馈。
        if (canAnnounce()) toast.success(t('nodes.cloneSuccess', { name: cloneName }));
      } catch (err) {
        console.error('[NodesScreen] clone failed:', err);
        toast.error(t('nodes.cloneFail'));
      }
    },
    [servers, t, stagingEnabled, submitEdit]
  );

  /* 卡上「编辑」。此前是调用点的内联箭头 —— 那一个箭头就足以让**每张**卡的 `memo` 恒失效
     （props 浅比较里恒有一个新函数引用），memo 反而只剩比较开销。卡片的其余回调
     （测速/复制/克隆/设为出口/删除/勾选）本来就都是 useCallback，只差这一个。 */
  const editNode = useCallback(
    (server: ServerConfig) => openDialog(editDialogFor(server)),
    [openDialog]
  );

  const toggleSelect = useCallback((server: ServerConfig) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(server.id)) next.delete(server.id);
      else next.add(server.id);
      return next;
    });
  }, [setSelectedIds]);

  const selectAll = useCallback(() => {
    const allSelected =
      visibleServers.length > 0 && visibleServers.every((server) => selectedIds.has(server.id));
    setSelectedIds((previous) => {
      const next = new Set(previous);
      for (const server of visibleServers) {
        if (allSelected) next.delete(server.id);
        else next.add(server.id);
      }
      return next;
    });
  }, [visibleServers, selectedIds, setSelectedIds]
  );

  // allSettled 而非 all：批选里混进一个无分享链接形态的协议（WG/TS/SSH/Custom），all 会整体 reject
  // → 本可成功的链接一条都进不了剪贴板。改为能复制的照常复制，跳过的如实报数。
  const copyLinksBatch = useCallback(async () => {
    if (selectedIds.size === 0) return;
    const targets = visibleServers.filter((s) => selectedIds.has(s.id));
    const settled = await Promise.allSettled(targets.map((s) => api.server.generateUrl(s)));
    const urls = settled
      .filter((r): r is PromiseFulfilledResult<string> => r.status === 'fulfilled')
      .map((r) => r.value);
    const skipped = settled.length - urls.length;
    if (urls.length === 0) {
      toast.error(t('nodes.copyLinkUnsupported'));
      return;
    }
    try {
      await navigator.clipboard.writeText(urls.join('\n'));
      toast.success(
        skipped > 0
          ? t('nodes.copyLinksPartial', { count: urls.length, skipped })
          : t('nodes.copyLinksOk', { count: urls.length })
      );
    } catch (err) {
      console.error('[NodesScreen] batch copy links failed:', err);
      toast.error(t('nodes.copyLinksFailed'));
    }
  }, [visibleServers, selectedIds, t]);

  return { copyLink, cloneServer, editNode, toggleSelect, selectAll, copyLinksBatch };
}
