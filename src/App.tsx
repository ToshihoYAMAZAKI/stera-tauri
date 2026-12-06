import { useEffect, useRef, useState } from "react";
import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import { emit, listen } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import { readTextFile } from "@tauri-apps/plugin-fs";
import { setWorkerUrl } from "maplibre-gl";
import workerUrl from  "maplibre-gl/dist/maplibre-gl-worker.mjs?worker&url";
import type { FillLayerSpecification, LineLayerSpecification } from "maplibre-gl";
import "maplibre-gl/dist/maplibre-gl.css";
setWorkerUrl(workerUrl);
import proj4 from "proj4";
import type { FeatureCollection, Geometry } from "geojson";
import { logger } from "./utils/logger";
import { invoke } from "@tauri-apps/api/core"; 
// import { mkdir, BaseDirectory } from "@tauri-apps/plugin-fs";
import "./App.css";

// type / interface や proj4.defs：他のファイルでも使うようになったり、行数が長くなったりした場合は、src/types/geo.ts や src/utils/proj4Config.ts のように別ファイルへ切り出して import すると App.tsx がさらにスッキリします。

// 変換元（平面直角座標系）の定義をproj4に登録
// 例: JGD2011 / 平面直角座標第9系 (EPSG:6677)
proj4.defs([
  ['EPSG:6675',
  '+proj=tmerc +lat_0=36 +lon_0=137.1666666666667 +k=0.9999 +x_0=0 +y_0=0 +ellps=GRS80 +towgs84=0,0,0,0,0,0,0 +units=m +no_defs'],
  ['EPSG:6677',
  '+proj=tmerc +lat_0=36 +lon_0=139.8333333333333 +k=0.9999 +x_0=0 +y_0=0 +ellps=GRS80 +towgs84=0,0,0,0,0,0,0 +units=m +no_defs']
]);

// タブの種類を型定義
type TabId = "building" | "rooftype" | "landuse" | "terrain";

type StepStatus = 'idle' | 'processing' | 'step1_done' | 'step2_done' | 'step3_done' | 'step4_done' | 'step5_done';

type ExportFormat = 'dae' | 'obj' | 'stl';

interface Tab {
  id: TabId;
  label: string;
}

// Rust側の SplitResult と対応する型定義
interface SplitResult {
  futsuCount: number;
  kenrouCount: number;
  muhekishaCount: number;
  skippedCount: number;
  futsuPath: string;
  kenrouPath: string;
  muhekishaPath: string;
}

// Rust側の構造体と一致させる型定義
interface Point {
  x: number;
  y: number;
}
interface Quad {
  vertices: [Point, Point, Point, Point];
}
interface Triangle {
  vertices: [[number, number], [number, number], [number, number]];
}

const TABS: Tab[] = [
  { id: "building", label: "建物モデル" },
  { id: "rooftype", label: "屋根モデル" },
  { id: "landuse", label: "用途地域" },
  { id: "terrain", label: "地形モデル" },
];

const FORMAT_OPTIONS: { value: ExportFormat; label: string; ext: string }[] = [
  { value: "dae", label: "COLLADA (.dae)", ext: "dae" },
  { value: "obj", label: "Wavefront OBJ (.obj)", ext: "obj" },
  { value: "stl", label: "STL (.stl)", ext: "stl" },
];

// ログファイルの新規作成
const handleInit = async () => {
  // ファイルを新規作成（既存リセット）して出力
  await logger.createNew('[React] ログを初期化しました');
};
// ログファイルの追記
const handleAction = async () => {
  // 追記出力（Go の log.Println と同じ感覚）
  await logger.println('[React] ボタンクリック:', { user: 'taro', count: 1 });
};

// extractFileNameでファイル名を取得する
function extractFileName(filePath: string): string {
  return filePath.replace(/^.*[\\/]/, "");
}

// 1. メイン画面コンポーネント
function MainScreen() {
  const [sourceText, setSourceText] = useState<string>('');
  const [resultText, setResultText] = useState<string>('');
  // const [statusMessage, setStatusMessage] = useState<string>('');
  const [fileName, setFileName] = useState<string | null>(null); 
  const [activeTab, setActiveTab] = useState<TabId>("building");
  const [convertedData, setConvertedData] = useState<FeatureCollection | null>(null);
  const [status, setStatus] = useState("待機中");
  const [stepStatus, setStepStatus] = useState<StepStatus>("idle");
  const [selectedFileName, setSelectedFileName] = useState<string | null>(null);
  const [selectedEpsg, setSelectedEpsg] = useState<string>('EPSG:6675');
  // const [convertedGeoJson, setConvertedGeoJson] = useState<FeatureCollection | null>(null);
  // const [searchWord, setSearchWord] = useState<string>('');
  const [counts, setCounts] = useState<SplitResult | null>(null);
  const [isProcessing, setIsProcessing] = useState<boolean>(false);
  // const [message, setMessage] = useState<string>("待機中...");
  const [quads, setQuads] = useState<Quad[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [triangles, setTriangles] = useState<Triangle[]>([]);
  const [exportFormat, setExportFormat] = useState<ExportFormat>('dae');

  // const handleStart = async () => {
  //   setMessage("処理を開始します...");
  //   await invoke("start_process");
  // };
  // 初期メッセージを設定
  const [statusMessage, setStatusMessage] = useState<string>(
    "GeoJSONファイルを読み込んでください。"
  );

  // 座標配列を再帰的に変換するヘルパー関数
  const transformCoordinates = (coords: any, sourceProj: string, targetProj: string): any => {
    // [X, Y] または [X, Y, Z] の数値配列（末端の座標点）に到達した場合
    if (typeof coords[0] === 'number' && typeof coords[1] === 'number') {
      // 注意: 日本の測量座標系(Xが北、Yが東)とGIS(経度X、緯度Y)の軸順序に注意
      // proj4は [Easting(東方向), Northing(北方向)] の順で入力を受け取ります
      const [lon, lat] = proj4(sourceProj, targetProj, [coords[0], coords[1]]);
      return coords.length > 2 ? [lon, lat, coords[2]] : [lon, lat];
    }
    // 配列がネストしている場合（LineString, Polygon, MultiPolygonなど）は再帰処理
    return coords.map((coord: any) => transformCoordinates(coord, sourceProj, targetProj));
  };

  // GeoJSON全体のジオメトリを変換する関数
  const convertGeoJsonToLatLon = (
    geojson: FeatureCollection,
    sourceEpsg: string
  ): FeatureCollection => {
    const targetEpsg = 'EPSG:4326'; // WGS84 (緯度経度)
    const convertedFeatures = geojson.features.map((feature) => {
      if (!feature.geometry) return feature;
      const convertGeometry = (geometry: Geometry): Geometry => {
        if (geometry.type === 'GeometryCollection') {
          return {
            ...geometry,
            geometries: geometry.geometries.map(convertGeometry),
          };
        }
        return {
          ...geometry,
          coordinates: transformCoordinates(geometry.coordinates, sourceEpsg, targetEpsg),
        } as Geometry;
      };
      return {
        ...feature,
        geometry: convertGeometry(feature.geometry),
      };
    });
    return {
      ...geojson,
      features: convertedFeatures,
    };
  };

  // GeoJSONファイルを選択して座標変換し、別画面で地図表示する
  const handleSelectMap = async (): Promise<boolean> => {
    try {
      await logger.println('[React]「ファイルを開く」 ボタンクリック:');

      // 1. ファイル選択ダイアログを開く
      const selectedPath = await open({
        multiple: false,
        title: "GeoJSONファイルを選択",
        filters: [
          {
            name: "GeoJSON",
            extensions: ["geojson", "json"],
          },
        ],
      });

      // ★ キャンセルされた場合はメッセージ（status）を更新せず、false を返して終了
      if (!selectedPath) {
        // setStatus("ファイル選択がキャンセルされました");
        return false;
      }

      if (typeof selectedPath === "string") {
        setFileName(extractFileName(selectedPath));
      };

      setSelectedFileName(selectedPath);
      setStatus("ファイル読み込み中...");

      // 2. 選択されたファイルのテキストを読み込み、JSONとしてパース
      const fileContent = await readTextFile(selectedPath);
      setSourceText(fileContent);
      setResultText('');
      const geoJsonData = JSON.parse(fileContent);
      // 簡易バリデーション
      if (!geoJsonData || typeof geoJsonData !== "object" || !geoJsonData.type) {
        throw new Error("有効なGeoJSONフォーマットではありません。");
      }

      setStatus("座標を変換中...");
      const result = convertGeoJsonToLatLon(geoJsonData, selectedEpsg);
      setConvertedData(result);
      
      // 3. すでに地図ウィンドウが開いていれば一旦閉じる
      const existingWin = await WebviewWindow.getByLabel("map-window");
      if (existingWin) {
        await existingWin.close();
      }

      setStatus("別画面を開いています...");

      // 4. 新しいウィンドウを作成
      const webview = new WebviewWindow("map-window", {
        url: "/?view=map",
        title: `地図ビューア - ${selectedPath.split(/[\\/]/).pop()}`,
        width: 900,
        height: 700,
      });

      webview.once("tauri://created", async () => {
        // 別画面側のマウント完了通知を待ってからデータを送信
        const unlisten = await listen("map-window-ready", async () => {
          // await emit("load-map-data", geoJsonData);
          await emit("load-map-data", result);
          setStatus("別画面に地図データを表示しました");
          unlisten();
        });
      });

      webview.once("tauri://error", (e) => {
        console.error("ウインドウ作成エラー:", e);
        setStatus("別画面の作成に失敗しました");
      });

      return true; // ★ 正常完了

    } catch (error) {
      console.error(error);
      setStatus(`エラー: ${error instanceof Error ? error.message : String(error)}`);
      return false; // ★ エラー発生
    }
  };

  // 建築物標高ファイルを普通建物と堅ろう建物と無壁舎建物に分割する
  const handleSplit = async (): Promise<boolean> => {
    try {
      await logger.println('[React]「ファイルを分割」ボタンクリック:');
      
      if (!selectedFileName || typeof selectedFileName !== 'string') return false;

      setIsProcessing(true);
      setStatus('Rustで処理中...');
      setCounts(null);

      const result = await invoke<SplitResult>('split_geojson', {
        filePath: selectedFileName,
      });

      setCounts(result);
      setStatus('分割が完了しました！');
      return true;
    } catch (error) {
      setStatus(`エラー: ${String(error)}`);
      return false;
    } finally {
      setIsProcessing(false);
    }
  };

  // 普通建物に傾斜屋根を掛けるために四角形に分割する
  const handlePolygonSplit = async (): Promise<boolean> => {
    try {
      await logger.println('[React]「四角形に分割」ボタンクリック:');

      setIsProcessing(true);
      setStatus('Rustで処理中...');
      
      setError(null);
      const result = await invoke<Quad[]>("process_futsu_geojson");
      
      setQuads(result);
      setStatus('分割が完了しました！');
      return true;
    } catch (error) {
      setStatus(`エラー: ${String(error)}`);
      return false;
    } finally {
      setIsProcessing(false);
    }
  };

  // 三角メッシュに分割する処理
  const handleTriangleMesh = async (): Promise<boolean> => {
    try {
      await logger.println('[React]「三角メッシュに分割」ボタンクリック:');
      
      setIsProcessing(true);
      setStatus('Rustで三角メッシュ分割を実行中...');
      setError(null);

      const result = await invoke<Triangle[]>("process_triangle_mesh");

      setTriangles(result);
      setStatus('三角メッシュ分割が完了しました！');
      return true; // 正常完了
    } catch (error) {
      const errMsg = error instanceof Error ? error.message : String(error);
      setError(errMsg);
      setStatus(`エラー: ${errMsg}`);
      return false; // エラー発生
    } finally {
      setIsProcessing(false);
    }
  };

  // 変換を実行してファイルを保存する
  const handleSaveFile = async (): Promise<boolean> => {
    try {
      await logger.println(`[React]「変換して保存」ボタンクリック (形式: ${exportFormat}):`);
      
      // COLLADA以外を選んでいるのに三角メッシュ分割が未実行の場合の事前チェック
      // ※ handleStep5 で 'processing' に変わるため、triangles.length === 0 で判定するのが確実です
      if (exportFormat !== 'dae' && triangles.length === 0) {
        setStatus('エラー: COLLADA以外の形式を選択する場合は、先に「三角メッシュに分割」を実行してください。');
        return false;
      }
      
      const selectedOption = FORMAT_OPTIONS.find(opt => opt.value === exportFormat)!;
      // 元のファイル名から拡張子を除いたベース名を作成（例: building.geojson -> building.dae）
      const baseName = fileName ? fileName.replace(/\.[^/.]+$/, "") : "output_model";

      // 1. 保存先ダイアログを開く
      const savePath = await save({
        title: "3Dモデルを保存",
        defaultPath: `${baseName}.${selectedOption.ext}`,
        filters: [
          {
            name: selectedOption.label, extensions: [selectedOption.ext],
          },
        ],
      });

      // ★ キャンセルされた場合はメッセージを更新せずそのまま終了
      if (!savePath) {
        return false;
      }

      setIsProcessing(true);
      setStatus(`${selectedOption.label} に変換してで保存中...`);

      // 2. Rust側で変換とファイル書き出しを一括実行
      const msg = await invoke<string>('export_3d_model', {
        savePath: savePath,
        format: exportFormat,
      });

      setStatus(`${msg} (${extractFileName(savePath)})`);
      return true;
    } catch (error) {
      console.error("保存中にエラーが発生しました:", error);
      setStatus(`エラー: ${error instanceof Error ? error.message : String(error)}`);
      return false;
    } finally {
      setIsProcessing(false);
    }
  };

  // 共通の読み取り専用ボックスのスタイル
  // const viewerStyle: React.CSSProperties = {
  //   width: '100%',
  //   height: '40vh',
  //   border: '1px solid #ccc',
  //   borderRadius: '4px',
  //   padding: '10px',
  //   overflow: 'auto',
  //   whiteSpace: 'pre-wrap',
  //   fontFamily: 'monospace',
  //   fontSize: '12px',
  //   wordBreak: 'break-all',
  //   backgroundColor: '#f9f9f9',
  //   boxSizing: 'border-box',
  // };

  // const inputStyle: React.CSSProperties = {
  //   width: '80px',
  //   marginLeft: '4px',
  //   marginRight: '12px',
  // };

  // 処理1の実行
  const handleStep1 = async () => {
    const prevStatus = stepStatus; // 実行前の状態を保持（通常は 'idle'）
    setStepStatus('processing');
    try {
      const isSuccess = await handleSelectMap();
      // ★ キャンセルまたはエラー時は元の状態に戻して終了（完了メッセージを出さない）
      if (!isSuccess) {
        setStepStatus(prevStatus); // キャンセルされた場合は元の状態に戻す
        return;
      }
      // ここにAPI通信や重い処理を書く
      // await handleSelectMap();
      await new Promise((resolve) => setTimeout(resolve, 1000));
      setStepStatus('step1_done');
    } catch (error) {
      // エラー時の処理
      setStepStatus(prevStatus);
    }
  };

  // 処理2の実行
  const handleStep2 = async () => {
    setStepStatus('processing');
    try {
      await handleSplit();
      await new Promise((resolve) => setTimeout(resolve, 1000));
      setStepStatus('step2_done');
    } catch (error) {
      // エラー時の処理
    }
  };

  // 処理3の実行
  const handleStep3 = async () => {
    setStepStatus('processing');
    try {
      await handlePolygonSplit();
      await new Promise((resolve) => setTimeout(resolve, 1000));
      setStepStatus('step3_done');
    } catch (error) {
      // エラー時の処理
    }
  };

  // 処理4の実行
  const handleStep4 = async () => {
    const prevStatus = stepStatus; // 実行前の状態を保持（通常は 'step3_done'）
    setStepStatus('processing');

    try {
      const isSuccess = await handleTriangleMesh();
      // ★ キャンセルまたはエラー時は元の状態に戻して終了（完了メッセージを出さない）
      if (!isSuccess) {
        setStepStatus(prevStatus); // エラーが発生した場合は元の状態に戻す
        return;
      }

      await new Promise((resolve) => setTimeout(resolve, 1000));
      setStepStatus('step4_done'); // ★ ここで下部メッセージが step4_done に切り替わる
    } catch (error) {
      // エラー時の処理
      setStepStatus(prevStatus);
    }
  };

  // 処理5の実行
  const handleStep5 = async () => {
    const prevStatus = stepStatus; // 実行前の状態を保持（通常は 'step4_done'）
    setStepStatus('processing');
    try {
      const isSuccess = await handleSaveFile();
      // ★ キャンセルまたはエラー時は元の状態に戻して終了（完了メッセージを出さない）
      if (!isSuccess) {
        setStepStatus(prevStatus); // エラーが発生した場合は元の状態に戻す
        return;
      }
      
      await new Promise((resolve) => setTimeout(resolve, 1000));
      setStepStatus('step5_done'); // ★ ここで下部メッセージが step5_done に切り替わる
    } catch (error) {
      // エラー時の処理
      setStepStatus(prevStatus); // エラーが発生した場合は step4_done に戻す
    }
  };

  // 状態に応じたメッセージの定義
  const messages: Record<StepStatus, { done: string; next: string }> = {
    idle: {
      done: '',
      next: 'まずは「GeoJSONファイルを開く」ボタンを押して、基盤地図情報(国土地理院）からQGISで作成した建物標高.geojsonファイルを読み込ませて下さい。',
    },
    processing: {
      done: '処理を実行中です...',
      next: '完了するまでお待ちください。',
    },
    step1_done: {
      done: '✅ 建物標高.geojsonファイルが読み込まれました。',
      next: '👉 「GeoJSONファイルを分割」ボタンを押して、建物データを普通建物・堅ろう建物・無璧舎建物に分割して下さい。',
    },
    step2_done: {
      done: '✅ 建物データが普通建物・堅ろう建物・無璧舎建物に分割されました。',
      next: '👉 「普通建物を四角形に分割」ボタンを押して、普通建物に傾斜屋根をかける場合は四角形分割を行なって下さい。普通建物に傾斜屋根をかけない場合はファイル出力に進んでください。なお、COLLADAファイル以外で出力する場合は三角メッシュに分割して下さい。',
    },
    step3_done: {
      done: '✅ 普通建物に四角形分割が行われました。',
      next: '🎉 出力するファイル形式を選択して下さい。なお、COLLADAファイル以外で出力する場合は、先ず三角メッシュに分割して下さい。「変換を実行する」ボタンを押してファイルの変換を実行してください。',
    },
    step4_done: {
      done: '✅ 三角メッシュ分割が行われました。',
      next: '🎉 出力するファイル形式を選択して下さい。「変換を実行する」ボタンを押してファイルの変換を実行してください。',
    },
    step5_done: {
      done: '✅ 指定されたファイル形式でファイル出力が行われました。',
      next: '🎉 処理が完了しました。必要に応じて、別画面で地図表示を確認してください。',
    },
  }; 

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100vh" }}>
      <h2>3次元都市モデル制作ツール</h2>

      {/* タブバー上部エリア */}
      <div style={{ display: "flex", borderBottom: "1px solid #ccc", background: "#f5f5f5" }}>
        {TABS.map((tab) => (
          <button
            key={tab.id}
            onClick={() => setActiveTab(tab.id)}
            style={{
              padding: "8px 16px",
              border: "none",
              background: activeTab === tab.id ? "#fff" : "transparent",
              borderBottom: activeTab === tab.id ? "2px solid #007acc" : "none",
              fontWeight: activeTab === tab.id ? "bold" : "normal",
              cursor: "pointer",
            }}
            >
              {tab.label}
            </button>
        ))}
      </div>

      {/* コンテンツ表示エリア */}
      <div style={{ flex: 1, padding: "16px", overflow: "auto" }}>
        {activeTab === "building" &&
        <div style={{ padding: '20px', fontFamily: 'sans-serif', maxWidth: '1000px', margin: '0 auto' }}>
          
          {/* 上部操作ボタン */}
          <div style={{ marginBottom: '16px', display: 'flex', gap: '12px', alignItems: 'center' }}>
            {/* <button onClick={handleStep1} style={{ padding: '8px 16px', cursor: 'pointer' }}>
              GeoJSONファイルを開く
            </button> */}
            {/* 操作ボタン */}
            <button onClick={handleStep1} style={{ padding: '8px 16px', cursor: 'pointer' }} disabled={stepStatus !== 'idle'}>
              GeoJSONファイルを開く
            </button>
            {/* <button onClick={handleSelectMap} style={{ padding: '8px 16px', cursor: 'pointer', fontWeight: 'bold' }}>
              変換を実行する
            </button>
            <button onClick={handleSaveFile} style={{ padding: '8px 16px', cursor: 'pointer' }}>
              変換後のファイルを保存
            </button> */}
          </div>

          <div style={{ marginBottom: '1rem' }}>
            <label>変換元の座標系: </label>
            <select value={selectedEpsg} onChange={(e) => setSelectedEpsg(e.target.value)}>
              <option value="EPSG:6675">第7系（愛知・岐阜・三重など）</option>
              <option value="EPSG:6677">第9系（東京・福島など）</option>
            </select>
          </div>

          <div style={{ fontSize: '14px' }}>
            <p> 開いているファイル： {fileName ?? "未選択"}</p>
          </div>
          <div style={{ fontSize: '12px', marginLeft: '10px' }}>
            <p>データ件数： <strong>{Array.isArray(convertedData?.features) ? convertedData.features.length : 0}</strong> 件</p>
          </div>
          {/* <div className="container">
            <button onClick={handleStart}>処理開始</button>
          </div> */}

          {/* 中段操作ボタン */}
          <div style={{ marginBottom: '16px', display: 'flex', gap: '12px', alignItems: 'center' }}>
            <button onClick={handleStep2} disabled={stepStatus !== 'step1_done'} style={{ padding: '8px 16px', cursor: 'pointer' }}>
              {isProcessing ? '処理中...' : 'GeoJSONファイルを分割'}
            </button>
            {counts && (
              <ul style={{ fontSize: '14px' }}>
                <li>普通建物: {counts.futsuCount.toLocaleString()} 件</li>
                <li>堅ろう建物: {counts.kenrouCount.toLocaleString()} 件</li>
                <li>無壁舎建物: {counts.muhekishaCount.toLocaleString()} 件</li>
                {counts.skippedCount > 0 && (
                  <li>対象外（スキップ）: {counts.skippedCount.toLocaleString()} 件</li>
                )}
              </ul>
            )}
          </div>

          {/* ステップ3: 四角形分割 */}
          <div style={{ marginBottom: '16px', display: 'flex', gap: '12px', alignItems: 'center' }}>
            <button onClick={handleStep3} disabled={isProcessing || stepStatus !== 'step2_done'} style={{ padding: '8px 16px', cursor: 'pointer' }}>
              {isProcessing ? '処理中...' : '普通建物を四角形に分割'}
            </button>
            {error && <p style={{ color: "red" }}>{error}</p>}
              <p style={{ fontSize: '14px' }}>分割された四角形の数: {quads.length}</p>
          </div>

          {/* ステップ4: 三角メッシュ分割 */}
          <div style={{ marginBottom: '16px', display: 'flex', gap: '12px', alignItems: 'center' }}>
            <button onClick={handleStep4} disabled={isProcessing || (stepStatus !== 'step2_done' && stepStatus !== 'step3_done')} style={{ padding: '8px 16px', cursor: 'pointer' }}>
              {isProcessing ? '処理中...' : '三角メッシュに分割'}
            </button>
            {error && <p style={{ color: "red" }}>{error}</p>}
              <p style={{ fontSize: '14px' }}>分割された三角形の数: {triangles.length}</p>
          </div>

          <div style={{ paddingLeft: '16px', fontFamily: 'monospace', fontSize: '14px' }}>
              <p>進行状況：{status}</p>
          </div>

          {/* ステップ5（最終出力）: 出力形式の選択と変換・保存 */}
          <div style={{
            marginBottom: '20px', padding: "12px", backgroundColor: "#f8f9fa", border: "1px solid #ddd", borderRadius: "6px", display: 'flex', gap: '12px', alignItems: 'center' }}>
            <label style={{ fontWeight: "bold", fontSize: "14px" }}>出力ファイル形式:</label>
            <select value={exportFormat} onChange={(e) => setExportFormat(e.target.value as ExportFormat)} disabled={isProcessing} style={{ padding: '6px 10px', fontSize: '14px' }}>
              {FORMAT_OPTIONS.map((opt) => (
                <option key={opt.value} value={opt.value}>{opt.label}</option>
              ))}
            </select>
            <button onClick={handleStep5} disabled={isProcessing || (stepStatus !== 'step2_done' && stepStatus !== 'step3_done' && stepStatus !== 'step4_done' && stepStatus !== 'step5_done')}
            style={{ padding: '8px 18px', cursor: 'pointer', fontWeight: 'bold', backgroundColor: '#007acc', color: '#fff', border: 'none', borderRadius: '4px' }}>
              {isProcessing ? "変換・保存中..." : "変換を実行して保存"}
            </button>
          </div>
        </div>}

        {activeTab === "rooftype" && <div>ここに屋根タイプを設定する画面を表示</div>}
        {activeTab === "landuse" && <div>ここに用途地域の着色を設定する画面を表示</div>}
        {activeTab === "terrain" && <div>ここに地形モデルを作成する画面を表示</div>}
      </div>
      
      <div className="progress-box">
        {/* {statusMessage && (
          <div style={{ marginBottom: '16px', padding: '8px', backgroundColor: '#f0f4f8', borderRadius: '4px', fontSize: '14px', }}>
            {statusMessage}
          </div>
        )} */}
        {messages[stepStatus].done && <p><strong>{messages[stepStatus].done}</strong></p>}
        <p>{messages[stepStatus].next}</p>
        <div>
          <button onClick={handleInit} style={{ padding: '8px 16px', width: '120px', marginLeft: 'auto', cursor: 'pointer' }}>ログ新規作成</button>
          <button onClick={handleAction} style={{ padding: '8px 16px', width: '120px', marginLeft: 'auto', cursor: 'pointer' }}>ログ追記</button>
        </div>
      </div>
    </div>
  );
}

// 2. 別画面（地図表示）コンポーネント
function MapScreen() {
  const [convertedData, setConvertedData] = useState<FeatureCollection | null>(null);
  const mapContainerRef = useRef<HTMLDivElement | null>(null);
  const mapInstanceRef = useRef<import("maplibre-gl").Map | null>(null);
  const popupRef = useRef<import("maplibre-gl").Popup | null>(null);
  // 初期表示位置（名古屋周辺）
  const [viewState] = useState({
    longitude: 136.900,
    latitude: 35.185,
    zoom: 14,
  });

  // 建築物標高（m）に応じた連続色分け
  const ELEVATION_COLOR_EXPRESSION: any = [
    "interpolate",
    ["linear"],
    ["coalesce", ["to-number", ["get", "標高"]], 0.4],
    0.4, "#2c7bb6",
    2.5, "#abd9e9",
    5.0, "#ffffbf",
    7.5, "#fdae61",
    10.54, "#d7191c",
  ]

  // ポリゴン塗りつぶしのスタイル定義
  const fillLayerStyle: FillLayerSpecification = {
    id: 'geojson-fill',
    type: 'fill',
    source: 'my-geojson',
    paint: {
      'fill-color': ELEVATION_COLOR_EXPRESSION,
      'fill-opacity': 0.75,
    },
  };

  // ポリゴン境界線のスタイル定義
  const lineLayerStyle: LineLayerSpecification = {
    id: 'geojson-line',
    type: 'line',
    source: 'my-geojson',
    paint: {
      'line-color': '#333333',
      'line-width': 1,
    },
  };

  // GeoJSONの座標を再帰的に取り出し、表示範囲（bounds）を計算する
  const getGeoJsonBounds = (
    data: FeatureCollection,
    maplibre: typeof import("maplibre-gl")
  ) => {
    const bounds = new maplibre.LngLatBounds();
    const visit = (value: unknown) => {
      if (!Array.isArray(value)) return;
      if (
        value.length >= 2 &&
        typeof value[0] === "number" &&
        typeof value[1] === "number"
      ) {
        bounds.extend([value[0], value[1]]);
        return;
      }
      value.forEach(visit);
    };
    data.features.forEach((feature) => {
      if (feature.geometry) {
        if (feature.geometry.type === "GeometryCollection") {
          feature.geometry.geometries.forEach((geometry) => {
            if ("coordinates" in geometry) visit(geometry.coordinates);
          });
        } else {
          visit(feature.geometry.coordinates);
        }
      }
    });
    return bounds;
  };

  useEffect(() => {
    if (!mapContainerRef.current || mapInstanceRef.current) return;

    let cancelled = false;
    let unlisten: (() => void) | undefined;

    void (async () => {
      const maplibre = await import("maplibre-gl");
      if (cancelled || !mapContainerRef.current) return;

      const map = new maplibre.Map({
        container: mapContainerRef.current,
        style: {
          version: 8,
          sources: {
            gsi: {
              type: "raster",
              tiles: ["https://tile.openstreetmap.org/{z}/{x}/{y}.png"],
              tileSize: 256,
              attribution: "&copy; OpenStreetMap contributors",
            },
          },
          layers: [
            {
              id: "gsi-layer",
              type: "raster",
              source: "gsi",
            },
          ],
        },
        center: [viewState.longitude, viewState.latitude],
        zoom: viewState.zoom,
      });

      map.addControl(new maplibre.NavigationControl(), "top-right");
      mapInstanceRef.current = map;

      // クリック時のポップアップ表示イベント
      map.on("click", "geojson-fill", (e) => {
        if (!e.features || e.features.length === 0) return;

        const props = e.features[0].properties || {};
        // 属性情報をHTMLテーブルに整形
        const rows = Object.entries(props)
          .map(
            ([key, val]) =>
              `<tr>
                <th style="text-align:left; padding:2px 8px 2px 0; border-bottom:1px solid #eee; color:#555;">${key}</th>
                <td style="padding:2px 2; border-bottom:1px solid #eee;">${val ?? "-"}</td>
              </tr>`
          )
          .join("");

        const html= `
          <div style="max-height:240px; overflow-y:auto; font-size:12px; font-family:sans-serif;">
            <div style="font-weight:bold; margin-bottom:6px; border-bottom:2px solid #007acc; padding-bottom:2px;">
              建築物属性情報
            </div>
            <table style="border-collapse:collapse; eidth:100%;">
              <tbody>${rows}</tbody>
            </table>
          </div>
        `;

        popupRef.current?.remove();
        popupRef.current = new maplibre.Popup({ maxWidth: "320px" })
          .setLngLat(e.lngLat)
          .setHTML(html)
          .addTo(map);
      });

      // 建物ポリゴン上でマウスカーソルをポインターに変更
      map.on("mouseenter", "geojson-fill", () => {
        map.getCanvas().style.cursor = "pointer";
      });
      map.on("mouseleave", "geojson-fill", () => {
        map.getCanvas().style.cursor = "";
      });

      unlisten = await listen<FeatureCollection>("load-map-data", (event) => {
        setConvertedData(event.payload);
      });

      await emit("map-window-ready");
    })();

    return () => {
      cancelled = true;
      unlisten?.();
      popupRef.current?.remove();
      mapInstanceRef.current?.remove();
      mapInstanceRef.current = null;
    };
  }, [viewState]);

  useEffect(() => {
    const map = mapInstanceRef.current;
    if (!map || !convertedData) return;

    const updateData = async () => {
      const maplibre = await import("maplibre-gl");
      if (map.getSource("my-geojson")) {
        (map.getSource("my-geojson") as import("maplibre-gl").GeoJSONSource).setData(convertedData);
        const bounds = getGeoJsonBounds(convertedData, maplibre);
        if (!bounds.isEmpty()) map.fitBounds(bounds, { padding: 40, maxZoom: 18 });
        return;
      }

      map.addSource("my-geojson", {
        type: "geojson",
        data: convertedData,
      });
      map.addLayer(fillLayerStyle);
      map.addLayer(lineLayerStyle);
      const bounds = getGeoJsonBounds(convertedData, maplibre);
      if (!bounds.isEmpty()) map.fitBounds(bounds, { padding: 40, maxZoom: 18 });
    };

    if (map.isStyleLoaded()) {
      updateData();
    } else {
      map.once("load", updateData);
    }
  }, [convertedData]);

  return (
    <div style={{ position: "relative", width: "100vw", height: "100vh", margin: 0, padding: 0 }}>
      <div ref={mapContainerRef} style={{ width: "100vw", height: "100vh", margin: 0, padding: 0 }} />
      {/* 標高の凡例（レジェンド）表示 */}
      <div
        style={{
          position: "absolute",
          bottom: "24px",
          left: "12px",
          background: "rgba(255, 255, 255, 0.9)",
          padding: "10px 14px",
          borderRadius: "6px",
          boxShadow: "0 2px 6px rgba(0,0,0,0.2)",
          fontSize: "12px",
          fontFamily: "sans-serif",
          zIndex: 1,
        }}
      >
        <div style={{ fontWeight: "bold", marginBottom: "6px" }}>標高（m）</div>
        {[
          { color: "#d7191c", label: "10.5m以上" },
          { color: "#fdae61", label: "7.5m" },
          { color: "#ffffbf", label: "5.0m" },
          { color: "#abd9e9", label: "2.5m" },
          { color: "#2c7bb6", label: "0.4m以下" },
        ].map((item) => (
          <div key={item.label} style={{ display: "flex", alignItems: "center", marginBottom: "#3px" }}>
            <span
              style={{
                display: "inline-block",
                width: "14px",
                height: "14px",
                backgroundColor: item.color,
                border: "1px solid #999",
                marginRight: "6px",
              }}
            />
            <span>{item.label}</span>
          </div>
        ))}
      </div>
    </div>
  );
}

export function App() {
  const params = new URLSearchParams(window.location.search);
  const isMapView = params.get("view") === "map";

  return isMapView ? <MapScreen /> : <MainScreen />;
}

export default App;
