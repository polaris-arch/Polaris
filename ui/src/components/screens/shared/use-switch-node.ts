import { useCallback, useEffect } from 'react';
import { useTranslation } from 'react-i18next';
import type { ServerConfig } from '@/contracts/types';
import { useConfirmTwice } from '@/lib/confirm-twice';
import { toast } from '@/lib/error-handler';
import { serverSwitchErrorCode, serverSwitchErrorText } from '@/domain/action-error-text';
import { useAppStore } from '@/store/app-store';
import { needsApplyOnSelect } from '../home/pending-select-hint';
import { nodeUseAction, type NodeUseVia } from '../nodes/nodes-logic';
import { beginSwitchToast } from './switch-receipt-feedback';

// Cards and list rows share one pending choice. The Home picker stays single-tap.
export function useNodeCardSelection(connected: boolean) {
  const { t } = useTranslation();
  const { armed, confirmTwice, reset } = useConfirmTwice();
  useEffect(() => {
    if (!connected && armed?.startsWith('node-use:')) reset();
  }, [armed, connected, reset]);

  const chooseNode = useCallback((server: ServerConfig, via: NodeUseVia, select: () => void) => {
    const { config, pendingChanges } = useAppStore.getState();
    const action = nodeUseAction(
      server.id, config?.selectedServerId, needsApplyOnSelect(pendingChanges, server.id),
      via, { connected, autoSelected: config?.selectionIntent !== undefined },
    );
    if (action === 'noop') return;
    if (action === 'switch') {
      reset();
      return select();
    }

    const key = `node-use:${server.id}`;
    if (armed !== key) {
      toast.info(t(action === 'confirm-apply' ? 'nodes.useConfirmApplyToast' : 'nodes.useConfirmToast', {
        node: server.name,
      }));
    }
    confirmTwice(key, select);
  }, [armed, confirmTwice, connected, reset, t]);

  return { armed, confirmTwice, chooseNode, reset };
}

export function useSwitchNode(): (id: string) => Promise<void> {
  const { t } = useTranslation();
  const servers = useAppStore((s) => s.servers);
  const switchServer = useAppStore((s) => s.switchServer);

  return useCallback(
    async (id: string) => {
      const nodeName = servers.find((s) => s.id === id)?.name ?? '';
      const reportReceipt = beginSwitchToast(t, toast);
      try {
        const receipt = await switchServer(id);
        reportReceipt(receipt, nodeName);
      } catch (err) {
        reportReceipt(null, nodeName);
        console.error('[switch-node] switch server failed:', err);
        toast.error(
          serverSwitchErrorText(serverSwitchErrorCode(err), t)
        );
      }
    },
    [switchServer, servers, t]
  );
}
