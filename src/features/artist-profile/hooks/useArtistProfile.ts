import { useQuery } from '@tanstack/react-query';
import { api } from '@/lib/tauri';
import { DEFAULT_STALE_TIME, DEFAULT_GC_TIME } from '@/lib/query';

export function useArtistProfile(artistId: number | null) {
  return useQuery({
    queryKey: ['artist-profile', artistId],
    queryFn: () => api.getArtistProfile(artistId!),
    enabled: artistId !== null,
    staleTime: DEFAULT_STALE_TIME,
    gcTime: DEFAULT_GC_TIME,
  });
}
