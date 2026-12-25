import { useState } from 'react';
import { toast } from 'react-toastify';
import { acpChatSessionActions, acpChatSessionStore } from '../../acp/chatSessionStore';
import { cancelAcpElicitationRequestsForSession } from '../../acp/elicitationRequests';
import { cancelAcpPermissionRequestsForSession } from '../../acp/permissionRequests';
import { acpDeleteSession, type SessionListItem } from '../../acp/sessions';
import { AppEvents } from '../../constants/events';
import { defineMessages, useIntl } from '../../i18n';
import { ChatState } from '../../types/chatState';
import { errorMessage } from '../../utils/conversionUtils';
import { escapeBidiControls } from '../../utils/textDirection';
import { ConfirmationModal } from '../ui/ConfirmationModal';

export const deleteLabels = defineMessages({
  action: { id: 'sessions.action.delete', defaultMessage: 'Delete session' },
  cancel: { id: 'sessions.cancel', defaultMessage: 'Cancel' },
  title: { id: 'sessions.delete.title', defaultMessage: 'Delete Session' },
  message: {
    id: 'sessions.delete.message',
    defaultMessage:
      'Are you sure you want to delete the session "{name}"? This action cannot be undone.',
  },
  success: { id: 'sessions.toast.deleted', defaultMessage: 'Session deleted successfully' },
  failed: {
    id: 'sessions.toast.deleteFailed',
    defaultMessage: 'Failed to delete session "{name}": {error}',
  },
  busy: {
    id: 'sessions.delete.busy',
    defaultMessage: 'Stop the active task before deleting this chat.',
  },
});

interface DeleteSessionDialogProps {
  session: SessionListItem;
  busy: boolean;
  onClose: () => void;
  onDeleted: () => void;
}

export function DeleteSessionDialog({
  session,
  busy,
  onClose,
  onDeleted,
}: DeleteSessionDialogProps) {
  const intl = useIntl();
  const [deleting, setDeleting] = useState(false);
  const name = escapeBidiControls(session.name || session.id);

  async function remove() {
    if (deleting) return;
    const snapshot = acpChatSessionStore.getSnapshot(session.id);
    if (
      busy ||
      (snapshot &&
        (snapshot.chatState !== ChatState.Idle ||
          snapshot.activeRunId ||
          snapshot.activePromptAttemptId ||
          snapshot.pendingCancelPromptAttemptId))
    ) {
      toast.error(intl.formatMessage(deleteLabels.busy));
      onClose();
      return;
    }
    setDeleting(true);
    try {
      await acpDeleteSession(session.id);
    } catch (error) {
      toast.error(
        intl.formatMessage(deleteLabels.failed, {
          name,
          error: errorMessage(error, 'Unknown error'),
        })
      );
      setDeleting(false);
      return;
    }
    cancelAcpPermissionRequestsForSession(session.id);
    cancelAcpElicitationRequestsForSession(session.id);
    acpChatSessionActions.deleteSnapshot(session.id);
    window.dispatchEvent(
      new CustomEvent(AppEvents.SESSION_DELETED, { detail: { sessionId: session.id } })
    );
    toast.success(intl.formatMessage(deleteLabels.success));
    onClose();
    onDeleted();
  }

  return (
    <ConfirmationModal
      isOpen
      title={intl.formatMessage(deleteLabels.title)}
      message={intl.formatMessage(deleteLabels.message, { name })}
      confirmLabel={intl.formatMessage(deleteLabels.title)}
      cancelLabel={intl.formatMessage(deleteLabels.cancel)}
      confirmVariant="destructive"
      isSubmitting={deleting}
      onConfirm={remove}
      onCancel={() => !deleting && onClose()}
    />
  );
}
