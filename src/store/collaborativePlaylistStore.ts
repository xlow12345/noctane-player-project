import { create } from "zustand";
import { persist } from "zustand/middleware";

export type CollaboratorRole = "owner" | "editor";

export interface Collaborator {
  userId: string;
  name: string;
  role: CollaboratorRole;
  avatarUrl?: string | null;
}

export type CollaborationAction = "created" | "added" | "removed" | "joined" | "left";

export interface CollaborativePlaylist {
  id: string; // Local playlist ID
  collabId: string; // Unique collaboration ID (shared invite link)
  name: string;
  owner: string; // Current user's ID
  collaborators: Collaborator[];
  activityLog: CollaborationActivity[];
  createdAt: number;
  updatedAt: number;
}

export interface CollaborationActivity {
  userId: string;
  userName: string;
  action: CollaborationAction;
  trackTitle?: string;
  timestamp: number;
}

interface CollaborativePlaylistState {
  collaborations: Record<string, CollaborativePlaylist>; // key: collabId
  isCollaborative: (playlistId: string) => boolean;
  getCollaboration: (playlistId: string) => CollaborativePlaylist | null;
  makeCollaborative: (playlistId: string, playlistName: string) => void;
  addCollaborator: (collabId: string, userId: string, name: string, role?: CollaboratorRole) => void;
  removeCollaborator: (collabId: string, userId: string) => void;
  addActivity: (collabId: string, activity: Omit<CollaborationActivity, "timestamp">) => void;
  leaveCollaboration: (collabId: string, userId: string) => void;
}

const currentUserId = "current_user";
const currentUserName = "You";

export const useCollaborativePlaylistStore = create<CollaborativePlaylistState>()(
  persist(
    (set, get) => ({
      collaborations: {},

      isCollaborative: (playlistId) => {
        return Object.values(get().collaborations).some((c) => c.id === playlistId);
      },

      getCollaboration: (playlistId) => {
        return Object.values(get().collaborations).find((c) => c.id === playlistId) ?? null;
      },

      makeCollaborative: (playlistId, playlistName) => {
        const collabId = `collab_${Math.random().toString(36).slice(2, 9)}`;
        const collab: CollaborativePlaylist = {
          id: playlistId,
          collabId,
          name: playlistName,
          owner: currentUserId,
          collaborators: [
            { userId: currentUserId, name: currentUserName, role: "owner", avatarUrl: null },
          ],
          activityLog: [
            {
              userId: currentUserId,
              userName: currentUserName,
              action: "created" as CollaborationAction,
              timestamp: Date.now(),
            },
          ],
          createdAt: Date.now(),
          updatedAt: Date.now(),
        };
        set((state) => ({
          collaborations: { ...state.collaborations, [collabId]: collab },
        }));
      },

      addCollaborator: (collabId, userId, name, role = "editor") => {
        set((state) => {
          const collab = state.collaborations[collabId];
          if (!collab || collab.collaborators.some((c) => c.userId === userId)) return state;
          const newCollab: CollaborativePlaylist = {
            ...collab,
            collaborators: [
              ...collab.collaborators,
              { userId, name, role, avatarUrl: null },
            ],
            activityLog: [
              ...collab.activityLog,
              { userId, userName: name, action: "joined" as CollaborationAction, timestamp: Date.now() },
            ],
            updatedAt: Date.now(),
          };
          return {
            collaborations: { ...state.collaborations, [collabId]: newCollab },
          };
        });
      },

      removeCollaborator: (collabId, userId) => {
        set((state) => {
          const collab = state.collaborations[collabId];
          if (!collab) return state;
          const newCollab: CollaborativePlaylist = {
            ...collab,
            collaborators: collab.collaborators.filter((c) => c.userId !== userId),
            activityLog: [
              ...collab.activityLog,
              { userId: currentUserId, userName: currentUserName, action: "left" as CollaborationAction, timestamp: Date.now() },
            ],
            updatedAt: Date.now(),
          };
          return {
            collaborations: { ...state.collaborations, [collabId]: newCollab },
          };
        });
      },

      addActivity: (collabId, activity) => {
        set((state) => {
          const collab = state.collaborations[collabId];
          if (!collab) return state;
          const newCollab: CollaborativePlaylist = {
            ...collab,
            activityLog: [
              { ...activity, action: activity.action as CollaborationAction, timestamp: Date.now() },
              ...collab.activityLog,
            ].slice(0, 50),
            updatedAt: Date.now(),
          };
          return {
            collaborations: { ...state.collaborations, [collabId]: newCollab },
          };
        });
      },

      leaveCollaboration: (collabId, userId) => {
        set((state) => {
          const collab = state.collaborations[collabId];
          if (!collab) return state;
          const newCollab: CollaborativePlaylist = {
            ...collab,
            collaborators: collab.collaborators.filter((c) => c.userId !== userId),
            activityLog: [
              ...collab.activityLog,
              { userId, userName: currentUserName, action: "left" as CollaborationAction, timestamp: Date.now() },
            ],
            updatedAt: Date.now(),
          };
          if (newCollab.collaborators.length === 0) {
            const { [collabId]: _, ...rest } = state.collaborations;
            return { collaborations: rest };
          }
          return { collaborations: { ...state.collaborations, [collabId]: newCollab } };
        });
      },
    }),
    { name: "noctane_collaborative_playlists" }
  )
);
