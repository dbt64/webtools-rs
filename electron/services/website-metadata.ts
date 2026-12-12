import { fetchWebsiteMetadata as fetchMetadata, type WebsiteMetadata } from './favicon-fetcher'
import { validateExternalUrl } from './external-opener'

export class WebsiteMetadataService {
  async fetch(rawUrl: string): Promise<WebsiteMetadata> {
    const url = validateExternalUrl(rawUrl.trim())
    return fetchMetadata(url)
  }
}
