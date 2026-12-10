import { AudioLines, Box, File, Film, Folder, FolderOpen, Image, Images } from 'lucide-react';

const BY_MEDIA = { image: Image, video: Film, audio: AudioLines, scene: Box, other: File };

/** The icon for an item; the open folder's when there's no item. */
export function iconFor(item) {
  if (!item) return FolderOpen;
  if (item.kind === 'dir') return Folder;
  if (item.kind === 'seq') return Images;
  return BY_MEDIA[item.media] || File;
}

export default function ItemIcon({ item, size = 16, className }) {
  const Icon = iconFor(item);
  return <Icon size={size} strokeWidth={1.6} className={className} aria-hidden="true" />;
}
