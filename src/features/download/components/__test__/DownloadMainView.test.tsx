import { describe, it, expect, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import type { PlaylistInfo } from '@/bindings';
import { TooltipProvider } from '@/components/ui/tooltip';
import { createMockTrackInfo } from '@/test/factories';
import type { DownloadFlow } from '../../hooks/useDownloadPipeline';
import { DownloadMainView } from '../DownloadMainView';

const mockScanExistingTracks = vi.fn();
vi.mock('@/bindings', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/bindings')>();
  return {
    ...actual,
    commands: { ...actual.commands, scanExistingTracks: (...args: unknown[]) => mockScanExistingTracks(...args) },
  };
});

vi.mock('react-i18next', async (importOriginal) => ({
  ...(await importOriginal<typeof import('react-i18next')>()),
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock('@/features/auth/store', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/features/auth/store')>()),
  useIsSignedIn: () => false,
}));

vi.mock('@/features/settings', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/features/settings')>()),
  useIsDownloadEnabled: () => true,
}));

vi.mock('@/features/settings/store', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/features/settings/store')>()),
  useSettingsStore: (selector: (s: object) => unknown) => selector({ downloadPath: '/music', preservePlaylistOrder: true }),
}));

const playlist = (id: number): PlaylistInfo => ({
  id,
  title: `Playlist ${id}`,
  user: { id: 0, username: 'dj', avatar_url: null },
  artwork_url: null,
  track_count: 1,
  secret_token: null,
  tracks: [createMockTrackInfo({ id })],
});

const flowWith = (media: PlaylistInfo): DownloadFlow => ({
  url: 'https://soundcloud.com/dj/sets/mix',
  setUrl: vi.fn(),
  validation: null,
  isValidating: false,
  media,
  isLoading: false,
  error: null,
  isPending: false,
  handleDownload: vi.fn(),
});

describe('DownloadMainView', () => {
  it('should not show the downloaded count of the previous playlist while the next one is scanned', async () => {
    mockScanExistingTracks.mockResolvedValueOnce({ 1: '/music/1.mp3' }).mockReturnValueOnce(new Promise(() => {}));

    const { rerender } = render(<DownloadMainView flow={flowWith(playlist(1))} onDownloadTracks={vi.fn()} />, { wrapper: TooltipProvider });
    expect(await screen.findByTestId('already-downloaded-count')).toBeInTheDocument();

    rerender(<DownloadMainView flow={flowWith(playlist(2))} onDownloadTracks={vi.fn()} />);

    expect(screen.getByTestId('playlist-title')).toHaveTextContent('Playlist 2');
    expect(screen.queryByTestId('already-downloaded-count')).not.toBeInTheDocument();
  });
});
