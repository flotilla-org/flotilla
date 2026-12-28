// What the tests use of Node's own, which the page's tsconfig leaves out.
declare module "node:fs" {
  export function readFileSync(path: string, encoding: "utf8"): string;
}
declare module "node:http" {
  export interface Request {
    url?: string;
  }
  export interface Response {
    writeHead(status: number, headers: Record<string, string>): void;
    write(text: string): void;
    end(text?: string): void;
    destroy(): void;
    on(event: "close", then: () => void): void;
  }
  export interface Server {
    listen(port: number, host: string, then: () => void): void;
    address(): { port: number };
    close(): void;
    closeAllConnections(): void;
  }
  export function createServer(serve: (request: Request, response: Response) => void): Server;
}
